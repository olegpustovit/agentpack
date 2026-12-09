package gateway

import (
	"cmp"
	"context"
	"crypto/ed25519"
	"crypto/rand"
	"crypto/sha256"
	"database/sql"
	"encoding/hex"
	"encoding/pem"
	"errors"
	"fmt"
	"net/mail"
	"net/url"
	"path/filepath"
	"regexp"
	"strconv"
	"strings"
	"sync"
	"time"

	"golang.org/x/crypto/ssh"

	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/paths"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state"
)

type ResolvedGitIdentity struct {
	Identity  string `json:"identity,omitempty"`
	Via       string `json:"via"`
	Target    string `json:"target,omitempty"`
	Remote    string `json:"remote,omitempty"`
	RepoEmail string `json:"repo_email,omitempty"`
	CanPush   *bool  `json:"can_push,omitempty"`
}

type GitIdentityInput struct {
	Label       string `json:"label,omitempty"`
	Name        string `json:"name"`
	Email       string `json:"email"`
	Key         string `json:"key"`
	PrivateKey  string `json:"private_key,omitempty"`
	GitHubLogin string `json:"github_login,omitempty"`
	Upload      bool   `json:"upload,omitempty"`
}

var (
	errGitIdentityInput         = errors.New("invalid git identity")
	errGitIdentityRestartDenied = errors.New("only the session owner can change its git identity")
)

type gitIdentityInputError string

func (e gitIdentityInputError) Error() string { return string(e) }
func (e gitIdentityInputError) Unwrap() error { return errGitIdentityInput }

func validGitIdentityText(value string) bool {
	return value != "" && len(value) <= 254 && !strings.ContainsAny(value, "\r\n\x00")
}

func validGitIdentityEmail(value string) bool {
	if !validGitIdentityText(value) {
		return false
	}
	address, err := mail.ParseAddress(value)
	return err == nil && address.Address == value
}

// CreateGitIdentity saves an identity with an optional verified GitHub login supplied by the caller.
func (g *Gateway) CreateGitIdentity(ctx context.Context, account string, input GitIdentityInput, secret state.GitIdentitySecret) (GitIdentityInfo, error) {
	node, err := g.nodeID(ctx)
	if err != nil {
		return GitIdentityInfo{}, err
	}
	identity, err := newGitIdentity(account, node, input, secret)
	if err != nil {
		return GitIdentityInfo{}, err
	}
	if input.Upload {
		if err := g.uploadGitHubKeys(ctx, identity); err != nil {
			return GitIdentityInfo{}, g.undoGitHubKeyUpload(ctx, identity, err)
		}
		identity.Secret.KeyOnGitHub = true
	}
	if err := g.store.Credentials().InsertGitIdentity(ctx, identity); err != nil {
		if input.Upload {
			err = g.undoGitHubKeyUpload(ctx, identity, err)
		}
		return GitIdentityInfo{}, err
	}
	return publicGitIdentity(identity, 0), nil
}

func newGitIdentity(account, node string, input GitIdentityInput, secret state.GitIdentitySecret) (state.GitIdentity, error) {
	input.Label, input.Name, input.Email = strings.TrimSpace(input.Label), strings.TrimSpace(input.Name), strings.TrimSpace(input.Email)
	input.Label = cmp.Or(input.Label, input.Name)
	if !validGitIdentityText(input.Name) || !validGitIdentityText(input.Label) || !validGitIdentityEmail(input.Email) {
		return state.GitIdentity{}, gitIdentityInputError("a name and valid email are required; labels, names and emails must fit on one line")
	}
	var err error
	switch input.Key {
	case "create":
		secret.SSHPrivate, secret.SSHPublic, err = GenerateGitIdentityKey()
	case "paste":
		secret.SSHPrivate, secret.SSHPublic, err = ParseGitIdentityKey(input.PrivateKey)
	case "", "none":
	default:
		return state.GitIdentity{}, gitIdentityInputError("key must be create, paste or none")
	}
	if err != nil {
		return state.GitIdentity{}, err
	}
	secret.Generation = 1
	return state.GitIdentity{
		ID: "giti-" + network.RandomToken()[:32], Account: account, Label: input.Label, Name: input.Name,
		Email: input.Email, CreatedNode: node, CreatedAt: time.Now().UnixMilli(), Secret: secret,
	}, nil
}

func GenerateGitIdentityKey() (private, public string, err error) {
	pub, priv, err := ed25519.GenerateKey(rand.Reader)
	if err != nil {
		return "", "", err
	}
	block, err := ssh.MarshalPrivateKey(priv, "")
	if err != nil {
		return "", "", err
	}
	key, err := ssh.NewPublicKey(pub)
	if err != nil {
		return "", "", err
	}
	return string(pem.EncodeToMemory(block)), strings.TrimSpace(string(ssh.MarshalAuthorizedKey(key))), nil
}

func ParseGitIdentityKey(input string) (private, public string, err error) {
	input = strings.TrimSpace(strings.ReplaceAll(input, "\r\n", "\n")) + "\n"
	raw, err := ssh.ParseRawPrivateKey([]byte(input))
	var passphrase *ssh.PassphraseMissingError
	if errors.As(err, &passphrase) {
		return "", "", gitIdentityInputError("SSH private keys with a passphrase cannot be used")
	}
	if err != nil {
		return "", "", gitIdentityInputError("enter a valid SSH private key")
	}
	signer, err := ssh.NewSignerFromKey(raw)
	if err != nil {
		return "", "", gitIdentityInputError("unsupported SSH private key")
	}
	return input, strings.TrimSpace(string(ssh.MarshalAuthorizedKey(signer.PublicKey()))), nil
}

func (g *Gateway) ReplaceGitIdentityKey(ctx context.Context, account, id string) error {
	private, public, err := GenerateGitIdentityKey()
	if err != nil {
		return err
	}
	return g.store.Credentials().UpdateGitIdentitySecret(ctx, account, id, func(secret *state.GitIdentitySecret) error {
		secret.SSHPrivate, secret.SSHPublic, secret.KeyOnGitHub = private, public, false
		return nil
	})
}

var gitRemotePart = regexp.MustCompile(`^[A-Za-z0-9._-]+$`)

// gitRemoteKey accepts network origins, strips credentials and ports, and returns host/owner/repo.
func gitRemoteKey(origin string) string {
	origin = strings.TrimSpace(origin)
	var host, path string
	if strings.Contains(origin, "://") {
		remote, err := url.Parse(origin)
		if err != nil {
			return ""
		}
		switch remote.Scheme {
		case "ssh", "git", "http", "https":
		default:
			return ""
		}
		host, path = remote.Hostname(), strings.TrimPrefix(remote.Path, "/")
	} else {
		var ok bool
		host, path, ok = strings.Cut(origin, ":")
		if !ok {
			return ""
		}
		if _, after, ok := strings.Cut(host, "@"); ok {
			host = after
		} else if !strings.Contains(host, ".") {
			return "" // includes Windows drive paths
		}
	}
	owner, repo, ok := strings.Cut(strings.TrimSuffix(path, ".git"), "/")
	if !ok || !gitRemotePart.MatchString(host) || !gitRemotePart.MatchString(owner) || !gitRemotePart.MatchString(repo) ||
		owner == "." || owner == ".." || repo == "." || repo == ".." {
		return ""
	}
	return strings.ToLower(host) + "/" + owner + "/" + repo
}

func gitIdentityFolder(path string) string {
	path = filepath.Clean(path)
	if real, err := filepath.EvalSymlinks(path); err == nil {
		return real
	}
	return path
}

func (g *Gateway) gitIdentityProject(ctx context.Context, info session.SessionInfo) string {
	if info.WorktreeOf != "" {
		return gitIdentityFolder(info.WorktreeOf)
	}
	if home, ok := g.workspaceFor(ctx, info.Directory); ok {
		if main, _, err := worktreeMain(ctx, home, info.Directory); err == nil {
			return gitIdentityFolder(main)
		}
	}
	return gitIdentityFolder(info.Directory)
}

func gitIdentityRemote(ctx context.Context, dir string) string {
	origin, _ := gitLine(ctx, dir, "config", "--local", "--get", "remote.origin.url")
	return gitRemoteKey(origin)
}

func gitRemoteOwner(remote string) string {
	if last := strings.LastIndexByte(remote, '/'); last >= 0 {
		return remote[:last]
	}
	return ""
}

func gitIdentityBinding(bindings []state.GitIdentityBinding, directory, node, remote string) state.GitIdentityBinding {
	var folder, repo, owner state.GitIdentityBinding
	github := strings.HasPrefix(remote, "github.com/")
	if github {
		remote = strings.ToLower(remote)
	}
	remoteOwner := gitRemoteOwner(remote)
	for _, b := range bindings {
		target := b.Target
		if github {
			target = strings.ToLower(target)
		}
		switch b.Scope {
		case "folder":
			if directory == "" || b.NodeID != node || len(b.Target) <= len(folder.Target) {
				continue
			}
			rel, err := filepath.Rel(b.Target, directory)
			if err == nil && rel != ".." && !strings.HasPrefix(rel, ".."+string(filepath.Separator)) {
				folder = b
			}
		case "repo":
			if target == remote && remote != "" && b.NodeID == "" {
				repo = b
			}
		case "owner":
			if target == remoteOwner && remoteOwner != "" && b.NodeID == "" {
				owner = b
			}
		}
	}
	if folder.Scope != "" {
		return folder
	}
	if repo.Scope != "" {
		return repo
	}
	return owner
}

// ResolveGitIdentity reports the identity and the Git metadata visible on this machine.
func (g *Gateway) ResolveGitIdentity(ctx context.Context, account string, info session.SessionInfo) (ResolvedGitIdentity, error) {
	resolved, identity, err := g.resolveGitIdentity(ctx, account, info, true)
	if err == nil {
		resolved.CanPush = g.gitHubPushPermission(ctx, resolved.Remote, identity)
	}
	return resolved, err
}

func (g *Gateway) resolveGitIdentity(ctx context.Context, account string, info session.SessionInfo, details bool) (ResolvedGitIdentity, state.GitIdentity, error) {
	resolved := ResolvedGitIdentity{Via: "machine", Remote: info.ProjectOrigin}
	var empty state.GitIdentity
	if info.Transport == "shell" {
		return resolved, empty, nil
	}
	if details && filepath.IsAbs(info.Directory) {
		if resolved.Remote == "" {
			resolved.Remote = gitIdentityRemote(ctx, info.Directory)
		}
		resolved.RepoEmail, _ = gitLine(ctx, info.Directory, "config", "--local", "--get", "user.email")
		if !validGitIdentityEmail(resolved.RepoEmail) {
			resolved.RepoEmail = ""
		}
	}
	if account == "" {
		return resolved, empty, nil
	}
	creds := g.store.Credentials()
	if info.GitIdentity != nil {
		resolved.Identity, resolved.Via = *info.GitIdentity, "session"
	} else {
		bindings, err := creds.GitIdentityBindings(ctx, account)
		if err != nil {
			return resolved, empty, err
		}
		directory, node := "", info.NodeID
		if filepath.IsAbs(info.Directory) {
			if !details && resolved.Remote == "" {
				resolved.Remote = gitIdentityRemote(ctx, info.Directory)
			}
			if len(bindings) != 0 {
				directory = g.gitIdentityProject(ctx, info)
				if node == "" {
					node, err = g.nodeID(ctx)
					if err != nil {
						return resolved, empty, err
					}
				}
			}
		}
		if b := gitIdentityBinding(bindings, directory, node, resolved.Remote); b.Scope != "" {
			resolved.Identity, resolved.Via, resolved.Target = b.IdentityID, b.Scope, b.Target
		} else if path, github := strings.CutPrefix(resolved.Remote, "github.com/"); github {
			login, _, _ := strings.Cut(path, "/")
			identities, err := creds.GitIdentities(ctx, account)
			if err != nil {
				return resolved, empty, err
			}
			for _, identity := range identities {
				if strings.EqualFold(login, identity.Secret.GHLogin) {
					resolved.Identity, resolved.Via, resolved.Target = identity.ID, "github", identity.Secret.GHLogin
					return resolved, identity, nil
				}
			}
		}
		if resolved.Via == "machine" {
			resolved.Identity, err = creds.GitIdentityDefault(ctx, account)
			if err != nil {
				return resolved, empty, err
			}
			if resolved.Identity != "" {
				resolved.Via = "default"
			}
		}
	}
	if resolved.Identity == "" {
		return resolved, empty, nil
	}
	identity, err := creds.GitIdentity(ctx, account, resolved.Identity)
	if errors.Is(err, sql.ErrNoRows) {
		if resolved.Via == "default" {
			resolved.Identity, resolved.Via = "", "machine"
		}
		return resolved, empty, nil
	}
	return resolved, identity, err
}

func gitIdentityEnv(home string, identity state.GitIdentity) (map[string]string, error) {
	if !validGitIdentityText(identity.Name) || !validGitIdentityEmail(identity.Email) || strings.ContainsRune(identity.Secret.GHToken, 0) {
		return nil, errors.New("invalid stored git identity")
	}
	env := map[string]string{
		"GIT_AUTHOR_NAME": identity.Name, "GIT_AUTHOR_EMAIL": identity.Email,
		"GIT_COMMITTER_NAME": identity.Name, "GIT_COMMITTER_EMAIL": identity.Email,
	}
	var config [][2]string
	if identity.Secret.SSHPrivate != "" {
		if !filepath.IsLocal(identity.ID) || filepath.Base(identity.ID) != identity.ID || identity.ID == "." {
			return nil, errors.New("invalid git identity ID")
		}
		digest := sha256.Sum256([]byte(identity.Secret.SSHPrivate))
		root := filepath.Join(home, "git-identities")
		dir := filepath.Join(root, identity.ID, hex.EncodeToString(digest[:]))
		for _, path := range []string{root, filepath.Dir(dir), dir} {
			if err := paths.EnsureOwnedPrivateDirectory(path); err != nil {
				return nil, err
			}
		}
		key := filepath.Join(dir, "id_ed25519")
		if err := paths.WriteAtomic(key, []byte(identity.Secret.SSHPrivate), 0o600); err != nil {
			return nil, err
		}
		if err := paths.WriteAtomic(key+".pub", []byte(identity.Secret.SSHPublic+"\n"), 0o644); err != nil {
			return nil, err
		}
		quoted := "'" + strings.ReplaceAll(key, "'", "'\\''") + "'"
		env["GIT_SSH_COMMAND"] = "ssh -i " + quoted + " -o IdentitiesOnly=yes -o IdentityAgent=none"
		config = append(config, [2]string{"gpg.format", "ssh"}, [2]string{"user.signingkey", key + ".pub"},
			[2]string{"commit.gpgsign", "true"}, [2]string{"tag.gpgsign", "true"})
	}
	if identity.Secret.GHToken != "" {
		env["GH_TOKEN"] = identity.Secret.GHToken
		config = append(config, [2]string{"credential.https://github.com.helper", ""},
			[2]string{"credential.https://github.com.helper", "!gh auth git-credential"})
	}
	if len(config) != 0 {
		env["GIT_CONFIG_COUNT"] = strconv.Itoa(len(config))
		for i, entry := range config {
			env[fmt.Sprintf("GIT_CONFIG_KEY_%d", i)] = entry[0]
			env[fmt.Sprintf("GIT_CONFIG_VALUE_%d", i)] = entry[1]
		}
	}
	return env, nil
}

func (g *Gateway) validateGitIdentityOverride(ctx context.Context, actor session.Actor, override *string) error {
	if override == nil || *override == "" {
		return nil
	}
	if !actor.HasAccount() || !g.accountEnabled(ctx, actor.User) {
		return gitIdentityInputError("an enabled account is required to select a git identity")
	}
	_, err := g.store.Credentials().GitIdentity(ctx, actor.User, *override)
	if errors.Is(err, sql.ErrNoRows) {
		return gitIdentityInputError("git identity unavailable for this account")
	}
	return err
}

func (g *Gateway) saveGitIdentityRestart(ctx context.Context, id, operationID, identity string) error {
	return state.Transaction(ctx, g.store.DB, func(tx *sql.Tx) error {
		info, err := session.ScanSession(tx.QueryRowContext(ctx, "SELECT "+session.SessionColumns+" FROM sessions WHERE id=? AND node_id="+state.LocalNodeSQL+" AND archived_at=0", id))
		if err != nil {
			return err
		}
		actor, _ := session.ActorFrom(ctx)
		if !actor.CanWriteSession(info) {
			return errGitIdentityRestartDenied
		}
		var existing string
		err = tx.QueryRowContext(ctx, "SELECT identity_id FROM session_git_identity_restarts WHERE session_id=? AND operation_id=?", id, operationID).Scan(&existing)
		if err == nil {
			if existing != identity {
				return gitIdentityInputError("this restart operation already selected another git identity")
			}
			return nil
		}
		if !errors.Is(err, sql.ErrNoRows) {
			return err
		}
		if info.Transport == "shell" {
			return gitIdentityInputError("shell sessions use the machine's git settings")
		}
		if identity != "" {
			var exists bool
			if info.StartedBy == nil || !info.StartedBy.HasAccount() {
				return gitIdentityInputError("an enabled account is required to select a git identity")
			}
			if err := tx.QueryRowContext(ctx, `SELECT EXISTS(SELECT 1 FROM git_identities i JOIN users u ON u.email=i.account
				WHERE i.id=? AND i.account=? AND u.disabled=0)`, identity, info.StartedBy.User).Scan(&exists); err != nil {
				return err
			}
			if !exists {
				return gitIdentityInputError("git identity unavailable for this account")
			}
		}
		if _, err := tx.ExecContext(ctx, "UPDATE sessions SET git_identity=? WHERE id=?", identity, id); err != nil {
			return err
		}
		_, err = tx.ExecContext(ctx, "INSERT INTO session_git_identity_restarts(session_id,operation_id,identity_id) VALUES (?,?,?)", id, operationID, identity)
		return err
	})
}

type gitPushPermissions struct {
	mu      sync.Mutex
	entries map[gitPushPermissionKey]gitPushPermission
}

type gitPushPermissionKey struct {
	identity, repo string
	tokenHash      [sha256.Size]byte
}

type gitPushPermission struct {
	value   *bool
	expires time.Time
}

func (g *Gateway) gitHubPushPermission(ctx context.Context, remote string, identity state.GitIdentity) *bool {
	cache := &g.gitPushPermissions
	token := identity.Secret.GHToken
	repo, ok := strings.CutPrefix(strings.ToLower(remote), "github.com/")
	if !ok || token == "" || strings.ContainsRune(token, 0) {
		return nil
	}
	key := gitPushPermissionKey{identity.ID, repo, sha256.Sum256([]byte(token))}
	now := time.Now()
	cache.mu.Lock()
	entry, cached := cache.entries[key]
	cache.mu.Unlock()
	if cached && now.Before(entry.expires) {
		return entry.value
	}
	var answer *bool
	probeCtx, cancel := context.WithTimeout(ctx, 2*time.Second)
	defer cancel()
	body, err := g.ghOutput(probeCtx, token, "", "check repository push permission", "api", "repos/"+repo, "--jq", ".permissions.push")
	if err == nil {
		switch strings.TrimSpace(string(body)) {
		case "true", "false":
			value := strings.TrimSpace(string(body)) == "true"
			answer = &value
		default:
			err = errors.New("GitHub CLI returned unknown repository push permission")
		}
	}
	if err != nil && ctx.Err() == nil {
		if event := obs.From(ctx); event != nil {
			event.Fail(err)
		}
	}
	if ctx.Err() == nil {
		cache.mu.Lock()
		if cache.entries == nil {
			cache.entries = make(map[gitPushPermissionKey]gitPushPermission)
		}
		for key, entry := range cache.entries {
			if !now.Before(entry.expires) {
				delete(cache.entries, key)
			}
		}
		cache.entries[key] = gitPushPermission{answer, now.Add(10 * time.Minute)}
		cache.mu.Unlock()
	}
	return answer
}
