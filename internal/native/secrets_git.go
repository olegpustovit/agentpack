package native

import (
	"crypto/sha256"
	"encoding/base64"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"maps"
	"net/http"
	"path/filepath"
	"slices"
	"strconv"
	"strings"

	"github.com/olegpustovit/agentpack/internal/paths"
)

// GitHubToken authorizes GitHub requests without exposing the stored token to the caller.
type GitHubToken struct{ value string }

func NewGitHubToken(value string) GitHubToken   { return GitHubToken{value: value} }
func (t GitHubToken) Valid() bool               { return t.value != "" && !strings.ContainsAny(t.value, "\r\n\x00") }
func (t GitHubToken) Digest() [sha256.Size]byte { return sha256.Sum256([]byte(t.value)) }
func (t GitHubToken) Do(client *http.Client, req *http.Request) (*http.Response, error) {
	authorized := req.Clone(req.Context())
	authorized.Header.Set("Authorization", "Bearer "+t.value)
	return client.Do(authorized)
}

func (t GitHubToken) Redact(value string) string {
	if t.value == "" {
		return value
	}
	value = strings.ReplaceAll(value, t.value, "[redacted]")
	encoded := base64.StdEncoding.EncodeToString([]byte("x-access-token:" + t.value))
	return strings.ReplaceAll(value, encoded, "[redacted]")
}

// Use supplies the token to an existing provider call outside agent delivery.
func (t GitHubToken) Use(call func(string)) { call(t.value) }

type GitIdentityDelivery struct {
	Login          string
	Aliases        []string
	Token          GitHubToken
	sshKey, sshPub string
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
	return GitIdentityDelivery{Login: wire.Login, Aliases: wire.Aliases, Token: NewGitHubToken(wire.Token), sshKey: wire.SSHPrivate, sshPub: wire.SSHPublic}, wire.Generation, nil
}

func DecodeLegacyGitDelivery(body []byte) (GitIdentityDelivery, error) {
	delivery, _, err := decodeGitIdentityDelivery(body)
	return delivery, err
}

func (c SecretCodec) OpenGitIdentityDelivery(record SecretRecord, key *[32]byte, envelope []byte, generation int64) (GitIdentityDelivery, error) {
	body, err := c.Open(record, key, envelope)
	if err != nil {
		return GitIdentityDelivery{}, err
	}
	defer clear(body)
	delivery, storedGeneration, err := decodeGitIdentityDelivery(body)
	if err != nil {
		return GitIdentityDelivery{}, err
	}
	if generation != storedGeneration {
		return GitIdentityDelivery{}, errors.New("invalid sealed git identity generation")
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

func (d GitIdentityDelivery) PrepareEnvironment(home, id, name, email string, prefixes []string) (GitProcessEnvironment, error) {
	if d.Token.value != "" && !d.Token.Valid() {
		return GitProcessEnvironment{}, errors.New("invalid stored git identity")
	}
	env := map[string]string{
		"GIT_AUTHOR_NAME": name, "GIT_AUTHOR_EMAIL": email,
		"GIT_COMMITTER_NAME": name, "GIT_COMMITTER_EMAIL": email,
	}
	var config [][2]string
	if d.sshKey != "" {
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
	body := []byte(d.sshKey)
	defer clear(body)
	digest := sha256.Sum256(body)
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
