package gateway

import (
	"context"
	"errors"
	"net/http"
	"net/url"
	"os"
	"os/exec"
	"strings"
	"time"

	"github.com/olegpustovit/agentpack/internal/gateway/mesh"
	"github.com/olegpustovit/agentpack/internal/native"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/state"
)

const gitIdentityScanKeyPath = "/api/git-identities/scan/key"

type scannedGitIdentity struct {
	Name   string                         `json:"name"`
	Email  string                         `json:"email"`
	GitHub string                         `json:"github,omitempty"`
	Keys   []native.GitIdentitySSHKeyInfo `json:"keys"`
}

func (g *Gateway) scanGitIdentities(w http.ResponseWriter, r *http.Request, _ string) {
	ctx := r.Context()
	home, err := os.UserHomeDir()
	if err != nil {
		fail(w, r, err)
		return
	}
	var out scannedGitIdentity
	readConfig := func(key string) string {
		value, err := network.GitLine(ctx, home, "config", "--global", "--get", key)
		if err != nil {
			var exit *exec.ExitError
			if !errors.As(err, &exit) || exit.ExitCode() != 1 {
				obs.From(ctx).Fail(errors.New("could not read global Git configuration"))
			}
			return ""
		}
		return value
	}
	out.Name, out.Email = readConfig("user.name"), readConfig("user.email")
	out.Keys, err = native.ScanMachineGitIdentityKeys(home)
	if err != nil {
		fail(w, r, err)
		return
	}
	ghCtx, cancel := context.WithTimeout(ctx, 5*time.Second)
	defer cancel()
	body, err := (native.GitHubToken{}).GHOutput(ghCtx, g.ghBinary, "", "read the machine login", "api", "user", "--jq", ".login")
	if err == nil {
		login := strings.TrimSpace(string(body))
		if native.ValidGitHubLogin(login) {
			out.GitHub = login
		} else {
			obs.From(ctx).Fail(errors.New("GitHub CLI returned an invalid machine login"))
		}
	} else if !errors.Is(err, native.ErrGitHubCLIUnavailable) {
		var exit *exec.ExitError
		if !errors.As(err, &exit) || exit.ExitCode() != 4 { // gh uses 4 when authentication is required
			obs.From(ctx).Fail(err)
		}
	}
	if out.GitHub != "" && len(out.Keys) != 0 {
		keys, err := (native.GitHubToken{}).ListSSHKeys(ghCtx, g.ghBinary, "user/keys")
		if err != nil {
			obs.From(ctx).Fail(err)
		} else {
			fingerprints := make(map[string]bool, len(keys))
			for _, key := range keys {
				if fingerprint := native.SSHKeyFingerprint(key.Key); fingerprint != "" {
					fingerprints[fingerprint] = true
				}
			}
			for i := range out.Keys {
				if out.Keys[i].Fingerprint != "" {
					found := fingerprints[out.Keys[i].Fingerprint]
					out.Keys[i].OnGitHub = &found
				}
			}
		}
	}
	network.WriteJSON(w, out)
}

func (g *Gateway) serveGitIdentityScanKey(w http.ResponseWriter, r *http.Request, _ string) {
	peer, _ := r.Context().Value(replicaPeerKey{}).(string)
	if !g.MeshPeer(peer) {
		http.Error(w, "mesh enrollment is required", http.StatusForbidden)
		return
	}
	private, err := native.ReadMachineGitIdentityKey(r.URL.Query().Get("path"))
	if err != nil {
		gitIdentityFailure(w, r, err)
		return
	}
	w.Header().Set("Content-Type", "application/octet-stream")
	if err := private.WriteLegacyTransfer(w); err != nil {
		obs.From(r.Context()).Fail(errors.New("could not send the selected SSH key"))
	}
}

type gitIdentityImportKey struct {
	Node string `json:"node"`
	Path string `json:"path"`
}

func (g *Gateway) fetchGitIdentityKey(ctx context.Context, account string, key gitIdentityImportKey) (native.SSHPrivateKey, error) {
	if key.Node == "" || key.Path == "" {
		return native.SSHPrivateKey{}, gitIdentityInputError("choose a machine and an SSH key")
	}
	if !g.MeshPeer(key.Node) {
		return native.SSHPrivateKey{}, gitIdentityInputError("the SSH key's machine is not enrolled")
	}
	ctx, cancel := context.WithTimeout(ctx, 5*time.Second)
	defer cancel()
	targetFor := g.tailnetTarget
	if g.gitIdentityImportTarget != nil {
		targetFor = g.gitIdentityImportTarget
	}
	target, err := targetFor(ctx, key.Node)
	if err != nil {
		return native.SSHPrivateKey{}, errors.New("the SSH key's machine is unavailable")
	}
	endpoint := target.JoinPath(gitIdentityScanKeyPath)
	endpoint.RawQuery = url.Values{"path": {key.Path}}.Encode()
	request, err := http.NewRequestWithContext(ctx, http.MethodGet, endpoint.String(), nil)
	if err != nil {
		return native.SSHPrivateKey{}, errors.New("could not request the selected SSH key")
	}
	request.Header.Set("X-Agentpack-User", account)
	request.Header.Set("traceparent", obs.TraceParent(ctx))
	client := http.Client{Transport: mesh.MutationTransport, CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse }}
	response, err := client.Do(request)
	if err != nil {
		return native.SSHPrivateKey{}, errors.New("the SSH key's machine did not answer")
	}
	defer response.Body.Close()
	if response.StatusCode != http.StatusOK || response.Header.Get("Content-Type") != "application/octet-stream" {
		return native.SSHPrivateKey{}, gitIdentityInputError("the selected SSH key is unavailable on its machine")
	}
	return native.ReadLegacyGitIdentityKey(response.Body)
}

func (g *Gateway) importGitIdentities(w http.ResponseWriter, r *http.Request, account string) {
	var input struct {
		Default string `json:"default"`
		Items   []struct {
			Name   string                `json:"name"`
			Email  string                `json:"email"`
			GitHub string                `json:"github"`
			Key    *gitIdentityImportKey `json:"key"`
		} `json:"items"`
	}
	if !network.ReadJSON(w, r, &input) {
		return
	}
	ctx := r.Context()
	node, err := g.nodeID(ctx)
	if err != nil {
		fail(w, r, err)
		return
	}
	identities := make([]state.GitIdentity, 0, len(input.Items))
	defaultEmail := ""
	emails := make(map[string]bool, len(input.Items))
	for _, item := range input.Items {
		email := strings.TrimSpace(item.Email)
		match := strings.ToLower(email)
		if emails[match] {
			badRequest(w, "each email may be imported once")
			return
		}
		emails[match] = true
		domain := email[strings.LastIndexByte(email, '@')+1:]
		label, _, _ := strings.Cut(domain, ".")
		if item.GitHub != "" {
			if !native.ValidGitHubLogin(item.GitHub) {
				badRequest(w, "invalid GitHub login")
				return
			}
			label = "@" + item.GitHub
		}
		identity, err := newGitIdentity(account, node, GitIdentityInput{Label: label, Name: item.Name, Email: email}, native.GitIdentitySecret{})
		if err != nil {
			gitIdentityFailure(w, r, err)
			return
		}
		if item.Key != nil {
			var private native.SSHPrivateKey
			if item.Key.Node == "local" || item.Key.Node == node {
				private, err = native.ReadMachineGitIdentityKey(item.Key.Path)
			} else {
				private, err = g.fetchGitIdentityKey(ctx, account, *item.Key)
			}
			if err == nil {
				identity.Secret.SSHPrivate, identity.Secret.SSHPublic, err = private.Parse()
			}
			if err != nil {
				gitIdentityFailure(w, r, err)
				return
			}
		}
		if strings.EqualFold(input.Default, identity.Email) {
			defaultEmail = identity.Email
		}
		identities = append(identities, identity)
	}
	if input.Default != "" && defaultEmail == "" {
		badRequest(w, "the default must be one of the imported emails")
		return
	}
	writeGitIdentityMutation(w, r, g.withGitIdentityWriter(ctx, func(creds state.Credentials, _ bool) error {
		return creds.ImportGitIdentities(ctx, identities, defaultEmail)
	}))
}
