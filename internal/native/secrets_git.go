package native

import (
	"context"
	"crypto/sha256"
	"encoding/base64"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"maps"
	"net/http"
	"net/url"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"strconv"
	"strings"

	"github.com/olegpustovit/agentpack/internal/paths"
)

// GitHubToken authorizes provider operations without exposing the stored token to the caller.
type GitHubToken struct{ value string }

func NewGitHubToken(value string) GitHubToken   { return GitHubToken{value: value} }
func (t GitHubToken) Present() bool             { return t.value != "" }
func (t GitHubToken) Valid() bool               { return t.value != "" && !strings.ContainsAny(t.value, "\r\n\x00") }
func (t GitHubToken) Digest() [sha256.Size]byte { return sha256.Sum256([]byte(t.value)) }
func (t GitHubToken) Do(client *http.Client, req *http.Request) (*http.Response, error) {
	authorized := req.Clone(req.Context())
	authorized.Header.Set("Authorization", "Bearer "+t.value)
	return client.Do(authorized)
}

func (t GitHubToken) Redact(value string) string {
	if !t.Present() || value == "" {
		return value
	}
	return InstalledSecretCodec().redactGitHubDiagnostic(value, t.value)
}

func (c SecretCodec) redactGitHubDiagnostic(value, token string) string {
	if token == "" {
		return value
	}
	if c.githubRedaction != nil {
		redacted, err := c.githubRedaction(value, token)
		if err != nil {
			return "[redacted]"
		}
		return redacted
	}
	value = strings.ReplaceAll(value, token, "[redacted]")
	encoded := base64.StdEncoding.EncodeToString([]byte("x-access-token:" + token))
	return strings.ReplaceAll(value, encoded, "[redacted]")
}

// RunGit scopes the credential to the expected host and keeps it out of argv and Git config.
func (t GitHubToken) RunGit(command *exec.Cmd, remoteURL, expectedURL string) error {
	if prefix := gitHubConfigScope(remoteURL, expectedURL); prefix != "" && t.Valid() {
		env := command.Env
		command.Env = append(slices.Clone(env), t.gitConfig(prefix)...)
		defer func() { command.Env = env }()
	}
	return command.Run()
}

func (t GitHubToken) gitConfig(prefix string) []string {
	auth := base64.StdEncoding.EncodeToString([]byte("x-access-token:" + t.value))
	return []string{"GIT_CONFIG_COUNT=2",
		"GIT_CONFIG_KEY_0=credential.helper", "GIT_CONFIG_VALUE_0=",
		"GIT_CONFIG_KEY_1=http." + prefix + ".extraHeader", "GIT_CONFIG_VALUE_1=Authorization: Basic " + auth}
}

func gitHubConfigScope(raw, expected string) string {
	remote, err := url.Parse(raw)
	if err != nil || (remote.Scheme != "http" && remote.Scheme != "https") || remote.Host == "" {
		return ""
	}
	origin, err := url.Parse(expected)
	if err != nil || !strings.EqualFold(remote.Scheme, origin.Scheme) || !strings.EqualFold(remote.Host, origin.Host) {
		return ""
	}
	return remote.Scheme + "://" + remote.Host + "/"
}

// CanRunCLI reports whether a stored token can be passed as a process environment value.
func (t GitHubToken) CanRunCLI() bool { return t.value != "" && !strings.ContainsRune(t.value, 0) }

var ErrGitHubCLIUnavailable = errors.New("GitHub CLI is unavailable")

func (t GitHubToken) ghCommand(ctx context.Context, exe, dir string, args ...string) (*exec.Cmd, error) {
	if exe == "" {
		var err error
		exe, err = paths.LookPathForBackground("gh")
		if err != nil {
			return nil, ErrGitHubCLIUnavailable
		}
	}
	cmd := exec.CommandContext(ctx, exe, args...)
	cmd.Env = append(os.Environ(), "GH_HOST=github.com", "GH_PROMPT_DISABLED=1", "GH_DEBUG=")
	if t.value != "" || dir != "" {
		cmd.Env = append(cmd.Env, "GH_TOKEN="+t.value, "GITHUB_TOKEN=")
	}
	if dir != "" {
		cmd.Env = append(cmd.Env, "GH_CONFIG_DIR="+dir)
	}
	return cmd, nil
}

func GitHubLoginCommand(ctx context.Context, exe, dir string, args ...string) (*exec.Cmd, error) {
	return (GitHubToken{}).ghCommand(ctx, exe, dir, args...)
}

func (t GitHubToken) GHOutput(ctx context.Context, exe, dir, operation string, args ...string) ([]byte, error) {
	cmd, err := t.ghCommand(ctx, exe, dir, args...)
	if err != nil {
		return nil, err
	}
	cmd.Stderr = io.Discard
	body, err := cmd.Output()
	if err != nil {
		// Command output and arguments can contain credentials.
		return nil, fmt.Errorf("GitHub CLI could not %s: %w", operation, err)
	}
	return body, nil
}

func (t GitHubToken) PushPermission(ctx context.Context, exe, repo string) (*bool, error) {
	body, err := t.GHOutput(ctx, exe, "", "check repository push permission", "api", "repos/"+repo, "--jq", ".permissions.push")
	if err != nil {
		return nil, err
	}
	switch strings.TrimSpace(string(body)) {
	case "true":
		return new(true), nil
	case "false":
		return new(false), nil
	default:
		return nil, errors.New("GitHub CLI returned unknown repository push permission")
	}
}

type GitIdentityDelivery struct {
	Login   string
	Aliases []string
	Token   GitHubToken
	sshKey  SSHPrivateKey
	sshPub  string
}

func decodeGitIdentityDelivery(body []byte) (GitIdentityDelivery, int64, error) {
	var wire struct {
		SSHPrivate string   `json:"ssh_private"`
		SSHPublic  string   `json:"ssh_public"`
		Token      string   `json:"gh_token"`
		Login      string   `json:"gh_login"`
		Aliases    []string `json:"gh_ssh_aliases"`
		Generation int64    `json:"generation"`
	}
	if json.Unmarshal(body, &wire) != nil {
		return GitIdentityDelivery{}, 0, errors.New("unreadable git identity secret")
	}
	return GitIdentityDelivery{Login: wire.Login, Aliases: wire.Aliases, Token: NewGitHubToken(wire.Token), sshKey: NewSSHPrivateKey(wire.SSHPrivate), sshPub: wire.SSHPublic}, wire.Generation, nil
}

func DecodeLegacyGitDelivery(body []byte) (GitIdentityDelivery, error) {
	delivery, _, err := decodeGitIdentityDelivery(body)
	return delivery, err
}

func (c SecretCodec) OpenGitIdentityDelivery(record SecretRecord, key *[32]byte, envelope []byte, generation int64) (GitIdentityDelivery, error) {
	if c.gitDelivery != nil {
		body, aad, err := sealedRecordInput(record, key, envelope)
		if err != nil {
			return GitIdentityDelivery{}, err
		}
		delivery, projected, err := c.gitDelivery(body, key[:], aad, generation)
		if err != nil {
			return GitIdentityDelivery{}, err
		}
		if projected {
			return delivery, nil
		}
	}
	var delivery GitIdentityDelivery
	_, err := c.openRecord(record, key, envelope, func(body []byte) error {
		decoded, storedGeneration, err := decodeGitIdentityDelivery(body)
		if err != nil {
			return err
		}
		if generation != storedGeneration {
			return errors.New("invalid sealed git identity generation")
		}
		delivery = decoded
		return nil
	})
	if err != nil {
		return GitIdentityDelivery{}, err
	}
	return delivery, nil
}

// GitProcessEnvironment is serialized only at the local worker delivery boundary.
type GitProcessEnvironment struct{ values map[string]string }

func (e GitProcessEnvironment) Merge(base map[string]string) map[string]string {
	if len(e.values) == 0 {
		return base
	}
	merged := make(map[string]string, len(base)+len(e.values))
	for name, value := range base {
		if _, overridden := e.values[strings.ToUpper(name)]; !overridden {
			merged[name] = value
		}
	}
	maps.Copy(merged, e.values)
	return merged
}

// PrepareAppEnvironment scopes HTTPS credentials to GitHub and leaves SSH URLs intact.
func (d GitIdentityDelivery) PrepareAppEnvironment(home, id, name, email string) (MCPEnvironment, error) {
	if !d.Token.Valid() {
		return MCPEnvironment{}, errors.New("invalid stored GitHub token")
	}
	git, err := d.PrepareEnvironment(home, id, name, email, nil)
	if err != nil {
		return MCPEnvironment{}, err
	}
	values := map[string]string{"GH_TOKEN": d.Token.value, "GITHUB_TOKEN": d.Token.value}
	for _, pair := range d.Token.gitConfig("https://github.com/") {
		key, value, _ := strings.Cut(pair, "=")
		values[key] = value
	}
	if ssh := git.values["GIT_SSH_COMMAND"]; ssh != "" {
		values["GIT_SSH_COMMAND"] = ssh
	}
	return NewMCPEnvironment(values), nil
}

func (d GitIdentityDelivery) PrepareEnvironment(home, id, name, email string, prefixes []string) (GitProcessEnvironment, error) {
	if !ValidGitIdentityText(name) || !ValidGitIdentityEmail(email) || d.Token.Present() && !d.Token.Valid() {
		return GitProcessEnvironment{}, errors.New("invalid stored git identity")
	}
	env := map[string]string{
		"GIT_AUTHOR_NAME": name, "GIT_AUTHOR_EMAIL": email,
		"GIT_COMMITTER_NAME": name, "GIT_COMMITTER_EMAIL": email,
	}
	var config [][2]string
	if d.sshKey.Present() {
		key, err := d.materializeKey(home, id)
		if err != nil {
			return GitProcessEnvironment{}, err
		}
		quoted := "'" + strings.ReplaceAll(key, "'", "'\\''") + "'"
		env["GIT_SSH_COMMAND"] = "ssh -i " + quoted + " -o IdentitiesOnly=yes -o IdentityAgent=none"
		config = append(config, [2]string{"gpg.format", "ssh"}, [2]string{"user.signingkey", key + ".pub"},
			[2]string{"commit.gpgsign", "true"}, [2]string{"tag.gpgsign", "true"})
	}
	if d.Token.Valid() {
		env["GH_TOKEN"], env["GH_HOST"], env["GH_DEBUG"] = d.Token.value, "github.com", ""
		config = append(config, [2]string{"credential.https://github.com.helper", ""},
			[2]string{"credential.https://github.com.helper", "!gh auth git-credential"})
		slices.Sort(prefixes)
		for _, prefix := range slices.Compact(prefixes) {
			config = append(config, [2]string{"url.https://github.com/.insteadOf", prefix})
		}
	}
	if len(config) != 0 {
		env["GIT_CONFIG_COUNT"] = strconv.Itoa(len(config))
		for i, entry := range config {
			env[fmt.Sprintf("GIT_CONFIG_KEY_%d", i)] = entry[0]
			env[fmt.Sprintf("GIT_CONFIG_VALUE_%d", i)] = entry[1]
		}
	}
	return GitProcessEnvironment{values: env}, nil
}

func (d GitIdentityDelivery) materializeKey(home, id string) (string, error) {
	if !filepath.IsLocal(id) || filepath.Base(id) != id || id == "." {
		return "", errors.New("invalid git identity ID")
	}
	body := []byte(d.sshKey.value)
	defer clear(body)
	digest := d.sshKey.Digest()
	root := filepath.Join(home, "git-identities")
	dir := filepath.Join(root, id, hex.EncodeToString(digest[:]))
	for _, path := range []string{root, filepath.Dir(dir), dir} {
		if err := paths.EnsureOwnedPrivateDirectory(path); err != nil {
			return "", err
		}
	}
	key := filepath.Join(dir, "id_ed25519")
	if err := paths.WriteAtomic(key, body, 0o600); err != nil {
		return "", err
	}
	if err := paths.WriteAtomic(key+".pub", []byte(d.sshPub+"\n"), 0o644); err != nil {
		return "", err
	}
	return key, nil
}
