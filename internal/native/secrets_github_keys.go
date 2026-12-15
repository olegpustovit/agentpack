package native

import (
	"context"
	"encoding/json"
	"errors"
	"os"
	"path/filepath"
	"slices"
	"strconv"
	"time"
)

type GitHubSSHKey struct {
	ID    int64
	Title string
	Key   string
}

func (t GitHubToken) ListSSHKeys(ctx context.Context, exe, endpoint string) ([]GitHubSSHKey, error) {
	body, err := t.GHOutput(ctx, exe, "", "list SSH keys", "api", endpoint, "--paginate", "--slurp")
	if err != nil {
		return nil, err
	}
	var pages [][]GitHubSSHKey
	if json.Unmarshal(body, &pages) != nil || pages == nil {
		return nil, errors.New("GitHub CLI returned invalid SSH key data")
	}
	return slices.Concat(pages...), nil
}

var gitHubSSHKeyTypes = [...]struct{ kind, endpoint string }{
	{"authentication", "user/keys"}, {"signing", "user/ssh_signing_keys"},
}

func (t GitHubToken) UploadSSHKeys(ctx context.Context, exe, identityID, publicKey string) error {
	ctx, cancel := context.WithTimeout(ctx, 15*time.Second)
	defer cancel()
	dir, err := os.MkdirTemp("", "agentpack-github-key-")
	if err != nil {
		return err
	}
	defer os.RemoveAll(dir)
	file := filepath.Join(dir, "identity.pub")
	if err := os.WriteFile(file, []byte(publicKey+"\n"), 0600); err != nil {
		return err
	}
	title := "agentpack " + identityID
	for _, keyType := range gitHubSSHKeyTypes {
		if _, err := t.GHOutput(ctx, exe, "", "add an SSH "+keyType.kind+" key",
			"ssh-key", "add", file, "--type", keyType.kind, "--title", title); err != nil {
			return err
		}
	}
	return nil
}

var ErrGitHubSSHKeyLoginRequired = errors.New("attach a GitHub login before removing GitHub keys")

// RemoveSSHKeys removes the authentication and signing keys managed for this identity.
func (t GitHubToken) RemoveSSHKeys(ctx context.Context, exe, identityID string) error {
	if t.value == "" {
		return ErrGitHubSSHKeyLoginRequired
	}
	ctx, cancel := context.WithTimeout(ctx, 15*time.Second)
	defer cancel()
	title := "agentpack " + identityID
	for _, keyType := range gitHubSSHKeyTypes {
		keys, err := t.ListSSHKeys(ctx, exe, keyType.endpoint)
		if err != nil {
			return err
		}
		for _, key := range keys {
			if key.ID <= 0 || key.Title != title {
				continue
			}
			if _, err := t.GHOutput(ctx, exe, "", "remove an SSH "+keyType.kind+" key",
				"api", "-X", "DELETE", keyType.endpoint+"/"+strconv.FormatInt(key.ID, 10)); err != nil {
				return err
			}
		}
	}
	return nil
}
