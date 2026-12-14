package gateway

import (
	"context"
	"errors"
	"io"
	"io/fs"
	"net/http"
	"net/url"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"time"

	"github.com/olegpustovit/agentpack/internal/gateway/mesh"
	"github.com/olegpustovit/agentpack/internal/native"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/state"
	"golang.org/x/crypto/ssh"
)

const (
	gitIdentityScanKeyPath = "/api/git-identities/scan/key"
	gitIdentityKeyLimit    = 64 << 10
)

type scannedGitIdentity struct {
	Name   string             `json:"name"`
	Email  string             `json:"email"`
	GitHub string             `json:"github,omitempty"`
	Keys   []scannedGitSSHKey `json:"keys"`
}

type scannedGitSSHKey struct {
	Path        string `json:"path"`
	Fingerprint string `json:"fingerprint"`
	State       string `json:"state"`
	OnGitHub    *bool  `json:"on_github,omitempty"`
}

func (g *Gateway) scanGitIdentities(w http.ResponseWriter, r *http.Request, _ string) {
	ctx := r.Context()
	home, err := os.UserHomeDir()
	if err != nil {
		fail(w, r, err)
		return
	}
	out := scannedGitIdentity{Keys: []scannedGitSSHKey{}}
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
	root, err := openIdentitySSHDirectory(home)
	if err == nil {
		defer root.Close()
		files, err := fs.ReadDir(root.FS(), ".")
		if err != nil {
			fail(w, r, err)
			return
		}
		for _, file := range files {
			name, ok := strings.CutSuffix(file.Name(), ".pub")
			if !ok || !validIdentityKeyName(name) {
				continue
			}
			key, _ := inspectIdentitySSHKey(root, name)
			out.Keys = append(out.Keys, key)
		}
	} else if !errors.Is(err, os.ErrNotExist) {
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
				if fingerprint := sshKeyFingerprint(key.Key); fingerprint != "" {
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

func openIdentitySSHDirectory(home string) (*os.Root, error) {
	root, err := os.OpenRoot(home)
	if err != nil {
		return nil, err
	}
	defer root.Close()
	info, err := root.Lstat(".ssh")
	if err != nil {
		return nil, err
	}
	if !info.IsDir() {
		return nil, os.ErrNotExist
	}
	sshDir, err := root.OpenRoot(".ssh")
	if err != nil {
		return nil, err
	}
	opened, err := sshDir.Stat(".")
	if err != nil || !os.SameFile(info, opened) {
		sshDir.Close()
		return nil, errors.New("the SSH directory changed while opening it")
	}
	return sshDir, nil
}

func validIdentityKeyName(name string) bool {
	return name != "." && filepath.IsLocal(name) && filepath.Base(name) == name && !strings.ContainsAny(name, "/\\\x00")
}

// readIdentitySSHFile accepts regular files only and opens them relative to the verified SSH directory.
func readIdentitySSHFile(root *os.Root, name string) ([]byte, error) {
	before, err := root.Lstat(name)
	if err != nil || !before.Mode().IsRegular() || before.Size() > gitIdentityKeyLimit {
		return nil, errors.New("unreadable SSH key file")
	}
	file, err := root.Open(name)
	if err != nil {
		return nil, errors.New("unreadable SSH key file")
	}
	defer file.Close()
	info, err := file.Stat()
	if err != nil || !os.SameFile(before, info) || !info.Mode().IsRegular() {
		return nil, errors.New("SSH key file changed while opening it")
	}
	body, err := io.ReadAll(io.LimitReader(file, gitIdentityKeyLimit+1))
	if err != nil || len(body) > gitIdentityKeyLimit {
		return nil, errors.New("could not read SSH key")
	}
	return body, nil
}

// inspectIdentitySSHKey requires a matching public file, so a transfer can only read keys eligible in a scan.
func inspectIdentitySSHKey(root *os.Root, name string) (scannedGitSSHKey, string) {
	key := scannedGitSSHKey{Path: filepath.Join(root.Name(), name), State: "unreadable"}
	public, err := readIdentitySSHFile(root, name+".pub")
	if err != nil {
		return key, ""
	}
	key.Fingerprint = sshKeyFingerprint(string(public))
	if key.Fingerprint == "" {
		return key, ""
	}
	private, err := readIdentitySSHFile(root, name)
	if err != nil {
		return key, ""
	}
	signer, err := ssh.ParsePrivateKey(private)
	var encrypted *ssh.PassphraseMissingError
	switch {
	case errors.As(err, &encrypted):
		key.State = "passphrase"
	case err == nil && ssh.FingerprintSHA256(signer.PublicKey()) == key.Fingerprint:
		key.State = "importable"
		return key, string(private)
	}
	return key, ""
}

func localGitIdentityKey(path string) (string, error) {
	home, err := os.UserHomeDir()
	if err != nil {
		return "", err
	}
	dir := filepath.Join(home, ".ssh")
	name := filepath.Base(path)
	if !validGitIdentityPath(path) || !validIdentityKeyName(name) || path != filepath.Join(dir, name) {
		return "", gitIdentityInputError("choose a key from the machine's SSH scan")
	}
	root, err := openIdentitySSHDirectory(home)
	if errors.Is(err, os.ErrNotExist) {
		return "", gitIdentityInputError("SSH key is no longer available")
	}
	if err != nil {
		return "", err
	}
	defer root.Close()
	key, private := inspectIdentitySSHKey(root, name)
	if key.State != "importable" {
		return "", gitIdentityInputError("the selected SSH key is not importable")
	}
	return private, nil
}

func (g *Gateway) serveGitIdentityScanKey(w http.ResponseWriter, r *http.Request, _ string) {
	peer, _ := r.Context().Value(replicaPeerKey{}).(string)
	if !g.MeshPeer(peer) {
		http.Error(w, "mesh enrollment is required", http.StatusForbidden)
		return
	}
	private, err := localGitIdentityKey(r.URL.Query().Get("path"))
	if err != nil {
		gitIdentityFailure(w, r, err)
		return
	}
	w.Header().Set("Content-Type", "application/octet-stream")
	if _, err := io.WriteString(w, private); err != nil {
		obs.From(r.Context()).Fail(errors.New("could not send the selected SSH key"))
	}
}

type gitIdentityImportKey struct {
	Node string `json:"node"`
	Path string `json:"path"`
}

func (g *Gateway) fetchGitIdentityKey(ctx context.Context, account string, key gitIdentityImportKey) (string, error) {
	if key.Node == "" || key.Path == "" {
		return "", gitIdentityInputError("choose a machine and an SSH key")
	}
	if !g.MeshPeer(key.Node) {
		return "", gitIdentityInputError("the SSH key's machine is not enrolled")
	}
	ctx, cancel := context.WithTimeout(ctx, 5*time.Second)
	defer cancel()
	targetFor := g.tailnetTarget
	if g.gitIdentityImportTarget != nil {
		targetFor = g.gitIdentityImportTarget
	}
	target, err := targetFor(ctx, key.Node)
	if err != nil {
		return "", errors.New("the SSH key's machine is unavailable")
	}
	endpoint := target.JoinPath(gitIdentityScanKeyPath)
	endpoint.RawQuery = url.Values{"path": {key.Path}}.Encode()
	request, err := http.NewRequestWithContext(ctx, http.MethodGet, endpoint.String(), nil)
	if err != nil {
		return "", errors.New("could not request the selected SSH key")
	}
	request.Header.Set("X-Agentpack-User", account)
	request.Header.Set("traceparent", obs.TraceParent(ctx))
	client := http.Client{Transport: mesh.MutationTransport, CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse }}
	response, err := client.Do(request)
	if err != nil {
		return "", errors.New("the SSH key's machine did not answer")
	}
	defer response.Body.Close()
	if response.StatusCode != http.StatusOK || response.Header.Get("Content-Type") != "application/octet-stream" {
		return "", gitIdentityInputError("the selected SSH key is unavailable on its machine")
	}
	body, err := io.ReadAll(io.LimitReader(response.Body, gitIdentityKeyLimit+1))
	if err != nil || len(body) > gitIdentityKeyLimit {
		return "", errors.New("could not read the selected machine's SSH key")
	}
	return string(body), nil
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
			var private string
			if item.Key.Node == "local" || item.Key.Node == node {
				private, err = localGitIdentityKey(item.Key.Path)
			} else {
				private, err = g.fetchGitIdentityKey(ctx, account, *item.Key)
			}
			if err == nil {
				identity.Secret.SSHPrivate, identity.Secret.SSHPublic, err = ParseGitIdentityKey(private)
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
