package gateway

import (
	"bufio"
	"bytes"
	"context"
	"crypto/sha256"
	"encoding/json"
	"errors"
	"fmt"
	"io"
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
	gitHubScope      = regexp.MustCompile("^[a-z][a-z_:]{0,62}$")
	githubLoginName  = regexp.MustCompile("^[A-Za-z0-9][A-Za-z0-9-]{0,38}$")
)

type gitHubProfile struct {
	Login   string   `json:"login"`
	Name    string   `json:"name"`
	Emails  []string `json:"emails"`
	Noreply string   `json:"noreply"`
	Private bool     `json:"private"`
}

type gitHubLogin struct {
	account string
	attempt *loginAttempt
	profile gitHubProfile
	token   string
	scopes  []string
}

func (g *Gateway) ghOutput(ctx context.Context, token, dir, operation string, args ...string) ([]byte, error) {
	return native.NewGitHubToken(token).GHOutput(ctx, g.ghBinary, dir, operation, args...)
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
		if !gitHubScope.MatchString(scope) {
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
			return g.finishGitHubLogin(ctx, dir, login)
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

func (g *Gateway) finishGitHubLogin(ctx context.Context, dir string, login *gitHubLogin) error {
	body, err := g.ghOutput(ctx, "", dir, "read the sign-in token", "auth", "token", "--hostname", "github.com")
	if err != nil {
		return err
	}
	token := strings.TrimSpace(string(body))
	if token == "" || strings.ContainsAny(token, "\r\n\x00") {
		return errors.New("GitHub CLI returned no valid sign-in token")
	}
	body, err = g.ghOutput(ctx, token, dir, "read the user profile", "api", "user", "--include")
	if err != nil {
		return err
	}
	response, err := http.ReadResponse(bufio.NewReader(bytes.NewReader(body)), nil)
	if err != nil {
		return errors.New("GitHub CLI returned an invalid user response")
	}
	defer response.Body.Close()
	body, err = io.ReadAll(response.Body)
	if err != nil {
		return errors.New("GitHub CLI returned an unreadable user response")
	}
	var scopes []string
	for scope := range strings.SplitSeq(response.Header.Get("X-OAuth-Scopes"), ",") {
		if scope = strings.TrimSpace(scope); gitHubScope.MatchString(scope) {
			scopes = append(scopes, scope)
		}
	}
	var user struct {
		ID          int64
		Login, Name string
	}
	if json.Unmarshal(body, &user) != nil || user.ID <= 0 || !githubLoginName.MatchString(user.Login) {
		return errors.New("GitHub CLI returned an invalid user profile")
	}
	profile := gitHubProfile{
		Login: user.Login, Name: user.Name, Emails: []string{},
		Noreply: fmt.Sprintf("%d+%s@users.noreply.github.com", user.ID, user.Login),
	}
	body, err = g.ghOutput(ctx, token, dir, "read the verified emails", "api", "user/emails", "--paginate", "--slurp")
	if err != nil {
		return err
	}
	var pages [][]struct {
		Email, Visibility string
		Primary, Verified bool
	}
	if json.Unmarshal(body, &pages) != nil || pages == nil {
		return errors.New("GitHub CLI returned invalid email data")
	}
	for _, email := range slices.Concat(pages...) {
		if email.Verified && validGitIdentityEmail(email.Email) {
			profile.Emails = append(profile.Emails, email.Email)
		}
		if email.Primary {
			profile.Private = email.Visibility != "public"
		}
	}
	login.profile, login.token, login.scopes = profile, token, scopes
	return nil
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
	network.WriteJSON(w, login.profile)
}

func (g *Gateway) completedGitHubLogin(account, id string) (*gitHubLogin, error) {
	login := g.gitHubLoginStep(account, id)
	if login == nil || login.attempt.current().State != "done" {
		return nil, gitIdentityInputError("finish signing in to GitHub first")
	}
	return login, nil
}

func (login *gitHubLogin) attach(secret *state.GitIdentitySecret) {
	if !strings.EqualFold(secret.GHLogin, login.profile.Login) {
		secret.KeyOnGitHub = false
	}
	secret.GHToken, secret.GHLogin = login.token, login.profile.Login
	secret.GHVerifiedEmails, secret.GHNoreply, secret.GHScopes = login.profile.Emails, login.profile.Noreply, login.scopes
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
		err = g.updateGitIdentitySecret(r.Context(), account, id, func(secret *state.GitIdentitySecret) error {
			login.attach(secret)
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
	if secret.GHToken == "" || sshKeyFingerprint(secret.SSHPublic) == "" {
		return gitIdentityInputError("a GitHub login and an SSH key are required")
	}
	return native.NewGitHubToken(secret.GHToken).UploadSSHKeys(ctx, g.ghBinary, identity.ID, secret.SSHPublic)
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
		return creds.UpdateGitIdentitySecret(ctx, account, id, func(secret *state.GitIdentitySecret) error {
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
	if err := g.removeGitHubKeys(context.WithoutCancel(ctx), identity.ID, native.NewGitHubToken(identity.Secret.GHToken)); err != nil {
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
