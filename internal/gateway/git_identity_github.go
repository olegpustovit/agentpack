package gateway

import (
	"context"
	"crypto/sha256"
	"errors"
	"fmt"
	"net/http"
	"os"
	"regexp"
	"slices"
	"strconv"
	"strings"
	"time"

	"golang.org/x/crypto/ssh"

	"github.com/olegpustovit/agentpack/internal/harness"
	"github.com/olegpustovit/agentpack/internal/native"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/state"
)

var (
	githubDeviceURL  = regexp.MustCompile("https://github[.]com/login/device\\b")
	githubDeviceCode = regexp.MustCompile("\\b[A-Z0-9]{4}-[A-Z0-9]{4}\\b")
)

type gitHubLogin struct {
	account string
	attempt *loginAttempt
	signIn  native.GitHubSignIn
}

func (g *Gateway) startGitHubLogin(w http.ResponseWriter, r *http.Request, account string) {
	if err := g.requireUnstagedVaultProvider(r.Context()); err != nil {
		fail(w, r, err)
		return
	}
	var input struct {
		Method string   `json:"method"`
		Scopes []string `json:"scopes"`
	}
	if !network.ReadJSON(w, r, &input) {
		return
	}
	if input.Method != "browser" {
		badRequest(w, "method must be browser")
		return
	}
	// Key upload and verified emails need these; gh itself always adds repo, read:org and gist.
	scopes := []string{"admin:public_key", "admin:ssh_signing_key", "user:email"}
	if len(input.Scopes) > 32 {
		badRequest(w, "too many GitHub scopes")
		return
	}
	for _, scope := range input.Scopes {
		if !native.ValidGitHubScope(scope) {
			badRequest(w, "invalid GitHub scope "+strconv.Quote(scope))
			return
		}
		if !slices.Contains(scopes, scope) {
			scopes = append(scopes, scope)
		}
	}
	ctx := context.WithoutCancel(r.Context())
	dir, err := os.MkdirTemp("", "agentpack-gh-")
	if err != nil {
		fail(w, r, err)
		return
	}
	cleanup := func() {
		if err := os.RemoveAll(dir); err != nil {
			_, event := obs.Start(ctx, "gateway", "github_login_cleanup")
			event.Fail(err)
			event.End()
		}
	}
	// Keep the device flow and its token entirely out of the user's normal gh config and keychain.
	cmd, err := native.GitHubLoginCommand(context.Background(), g.ghBinary, dir, "auth", "login", "--hostname", "github.com", "--web",
		"--git-protocol", "ssh", "--skip-ssh-key", "--scopes", strings.Join(scopes, ","), "--insecure-storage")
	if err != nil {
		cleanup()
		fail(w, r, err)
		return
	}

	login := &gitHubLogin{account: account}
	attempt, err := startLogin(harness.LoginFlow{
		Command: cmd, Link: githubDeviceURL, Code: githubDeviceCode, PrivateOutput: true,
		Finish: func() error {
			ctx, cancel := context.WithTimeout(ctx, 10*time.Second)
			defer cancel()
			var err error
			login.signIn, err = native.ReadGitHubDeviceSignIn(ctx, g.ghBinary, dir)
			return err
		},
		Cleanup: cleanup,
	})
	if err != nil {
		fail(w, r, err)
		return
	}
	login.attempt = attempt
	step := attempt.current()
	id := step.ID
	g.gitHubLogins.Store(id, login)
	time.AfterFunc(time.Until(step.ExpiresAt), func() {
		g.gitHubLogins.Delete(id)
		attempt.Cancel()
	})
	obs.Go("gateway.github_login", func() {
		<-attempt.done
		if step := attempt.current(); step.State == "failed" {
			_, event := obs.Start(ctx, "gateway", "github_login")
			event.Fail(errors.New(step.Error))
			event.End()
		}
	})
	step, err = attempt.waitLink(r.Context())
	if err != nil {
		g.gitHubLogins.Delete(id)
		attempt.Cancel()
		fail(w, r, err)
		return
	}
	network.WriteJSON(w, step)
}

func (g *Gateway) gitHubLoginStep(account, id string) *gitHubLogin {
	value, _ := g.gitHubLogins.Load(id)
	login, _ := value.(*gitHubLogin)
	if login == nil || login.account != account || !time.Now().Before(login.attempt.current().ExpiresAt) {
		return nil
	}
	return login
}

func (g *Gateway) getGitHubLogin(w http.ResponseWriter, r *http.Request, account string) {
	login := g.gitHubLoginStep(account, r.PathValue("step"))
	if login == nil {
		http.Error(w, "GitHub sign-in not found", http.StatusGone)
		return
	}
	network.WriteJSON(w, login.attempt.current())
}

func (g *Gateway) deleteGitHubLogin(w http.ResponseWriter, r *http.Request, account string) {
	if login := g.gitHubLoginStep(account, r.PathValue("step")); login != nil {
		g.gitHubLogins.Delete(r.PathValue("step"))
		login.attempt.Cancel()
	}
	writeGitIdentityMutation(w, r, nil)
}

func (g *Gateway) getGitHubProfile(w http.ResponseWriter, r *http.Request, account string) {
	login := g.gitHubLoginStep(account, r.PathValue("step"))
	if login == nil || login.attempt.current().State != "done" {
		http.Error(w, "GitHub sign-in is unavailable", http.StatusGone)
		return
	}
	network.WriteJSON(w, login.signIn.Profile)
}

func (g *Gateway) completedGitHubLogin(account, id string) (*gitHubLogin, error) {
	login := g.gitHubLoginStep(account, id)
	if login == nil || login.attempt.current().State != "done" {
		return nil, gitIdentityInputError("finish signing in to GitHub first")
	}
	return login, nil
}

func (g *Gateway) attachGitHubLogin(w http.ResponseWriter, r *http.Request, account string) {
	var input struct {
		Login string `json:"github_login"`
	}
	if !network.ReadJSON(w, r, &input) {
		return
	}
	login, err := g.completedGitHubLogin(account, input.Login)
	if err == nil {
		id := r.PathValue("id")
		defer g.lockGitIdentityKey(id)()
		err = g.updateGitIdentitySecret(r.Context(), account, id, func(secret *native.GitIdentitySecret) error {
			login.signIn.Attach(secret)
			return nil
		})
	}
	writeGitIdentityMutation(w, r, err)
}

func sshKeyFingerprint(public string) string {
	key, _, _, _, err := ssh.ParseAuthorizedKey([]byte(public))
	if err != nil {
		return ""
	}
	return ssh.FingerprintSHA256(key)
}

func (g *Gateway) uploadGitHubKeys(ctx context.Context, identity state.GitIdentity) error {
	secret := identity.Secret
	if !secret.GHToken.Present() || sshKeyFingerprint(secret.SSHPublic) == "" {
		return gitIdentityInputError("a GitHub login and an SSH key are required")
	}
	return secret.GHToken.UploadSSHKeys(ctx, g.ghBinary, identity.ID, secret.SSHPublic)
}

func (g *Gateway) lockGitIdentityKey(id string) func() {
	digest := sha256.Sum256([]byte(id))
	lock := &g.gitIdentityKeyLocks[int(digest[0])%len(g.gitIdentityKeyLocks)]
	lock.Lock()
	return lock.Unlock
}

func (g *Gateway) uploadGitIdentityKeys(w http.ResponseWriter, r *http.Request, account string) {
	id := r.PathValue("id")
	defer g.lockGitIdentityKey(id)()
	writeGitIdentityMutation(w, r, g.publishGitIdentityKeys(r.Context(), account, id))
}

func (g *Gateway) publishGitIdentityKeys(ctx context.Context, account, id string) error {
	return g.withGitIdentityWriter(ctx, func(creds state.Credentials, fenced bool) error {
		identity, err := creds.GitIdentity(ctx, account, id)
		if err != nil {
			return err
		}
		if identity.Sealed && !fenced {
			return errVaultWriteFence
		}
		if err := g.uploadGitHubKeys(ctx, identity); err != nil {
			return err
		}
		return creds.UpdateGitIdentitySecret(ctx, account, id, func(secret *native.GitIdentitySecret) error {
			if secret.SSHPublic != identity.Secret.SSHPublic || secret.GHToken != identity.Secret.GHToken {
				return gitIdentityInputError("the identity changed during upload; retry with the current key")
			}
			secret.KeyOnGitHub = true
			return nil
		})
	})
}

func (g *Gateway) undoGitHubKeyUpload(ctx context.Context, identity state.GitIdentity, cause error) error {
	if errors.Is(cause, errGitIdentityInput) {
		return cause
	}
	if err := g.removeGitHubKeys(context.WithoutCancel(ctx), identity.ID, identity.Secret.GHToken); err != nil {
		return errors.Join(cause, fmt.Errorf("clean up new GitHub keys: %w", err))
	}
	return cause
}

func (g *Gateway) removeGitHubKeys(ctx context.Context, id string, token native.GitHubToken) error {
	err := token.RemoveSSHKeys(ctx, g.ghBinary, id)
	if errors.Is(err, native.ErrGitHubSSHKeyLoginRequired) {
		return gitIdentityInputError(err.Error())
	}
	return err
}
