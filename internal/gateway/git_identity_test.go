package gateway

import (
	"bytes"
	"context"
	"crypto/ed25519"
	"crypto/rand"
	"encoding/json"
	"encoding/pem"
	"fmt"
	"net/http"
	"net/http/httptest"
	"net/url"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strings"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/native"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state"
	"golang.org/x/crypto/ssh"
)

func TestGitIdentityRemoteKey(t *testing.T) {
	for origin, want := range map[string]string{
		"git@GitHub.com:Acme/api.git":              "github.com/Acme/api",
		"ssh://git@github.com:22/acme/api":         "github.com/acme/api",
		"https://u:secret@GitHub.com/acme/api.git": "github.com/acme/api",
		"https://github.com/acme":                  "",
		"git@github.com:acme/../repo":              "",
		"file:///tmp/acme/api.git":                 "",
		`C:\acme\api.git`:                          "",
		"../acme/api.git":                          "",
	} {
		if got := gitRemoteKey(origin); got != want {
			t.Errorf("%s: got %q, want %q", origin, got, want)
		}
	}
}

func TestGitIdentityResolution(t *testing.T) {
	g, _ := identityGateway(t, t.TempDir(), nil)
	g.ghBinary = filepath.Join(t.TempDir(), "no-provider-cli")
	github := httptest.NewServer(http.NotFoundHandler())
	t.Cleanup(github.Close)
	g.gitHubAPIBase = github.URL
	dir := gitRepo(t)
	git(t, dir, "remote", "add", "origin", "ssh://git@github.com:22/Acme/api.git")
	git(t, dir, "config", "user.email", "repo@example.com")
	deep := filepath.Join(dir, "deep")
	if err := os.Mkdir(deep, 0o755); err != nil {
		t.Fatal(err)
	}
	worktree := t.TempDir()
	ctx, account, creds := t.Context(), testBrowserEmail, g.store.Credentials()
	node, err := g.nodeID(ctx)
	if err != nil {
		t.Fatal(err)
	}
	for _, id := range []string{"default", "owner", "repo", "folder", "longest", "session", "other-node"} {
		if err := creds.InsertGitIdentity(ctx, state.GitIdentity{ID: id, Account: account, Name: "Author", Email: "author@example.com"}); err != nil {
			t.Fatal(err)
		}
	}
	if err := creds.SetGitIdentityDefault(ctx, account, "default"); err != nil {
		t.Fatal(err)
	}
	bind := func(scope, target, node, id string) {
		t.Helper()
		if err := creds.SetGitIdentityBinding(ctx, account, state.GitIdentityBinding{Scope: scope, Target: target, NodeID: node, IdentityID: id}, nil); err != nil {
			t.Fatal(err)
		}
	}
	bind("owner", "github.com/Acme", "", "owner")
	bind("repo", "github.com/Acme/api", "", "repo")
	bind("folder", dir, node, "folder")
	bind("folder", deep, node, "longest")
	bind("folder", deep, "other-node", "other-node")

	for _, tc := range []struct {
		name, account, dir, worktreeOf, node string
		override                             *string
		wantID, via, target                  string
	}{
		{name: "session first", account: account, dir: deep, override: new("session"), wantID: "session", via: "session"},
		{name: "machine override", account: account, dir: deep, override: new(""), via: "session"},
		{name: "missing identity", account: account, dir: deep, override: new("deleted"), wantID: "deleted", via: "session"},
		{name: "longest", account: account, dir: deep, wantID: "longest", via: "folder", target: deep},
		{name: "this node only", account: account, dir: deep, node: "another-node", wantID: "repo", via: "repo", target: "github.com/Acme/api"},
		{name: "worktree inherits project", account: account, dir: worktree, worktreeOf: deep, wantID: "longest", via: "folder", target: deep},
		{name: "default", account: account, dir: worktree, wantID: "default", via: "default"},
		{name: "no identity", account: "other@example.com", dir: deep, via: "machine"},
		{name: "foreign identity", account: "other@example.com", dir: deep, override: new("session"), wantID: "session", via: "session"},
		{name: "folder boundary", account: account, dir: dir + "-adjacent", wantID: "default", via: "default"},
	} {
		t.Run(tc.name, func(t *testing.T) {
			info := session.SessionInfo{Directory: tc.dir, WorktreeOf: tc.worktreeOf, NodeID: tc.node, GitIdentity: tc.override}
			got, identity, err := g.resolveGitIdentity(ctx, tc.account, info, true)
			if err != nil || got.Identity != tc.wantID || got.Via != tc.via || got.Target != tc.target {
				t.Fatalf("got %+v (%v)", got, err)
			}
			if (tc.name == "missing identity" || tc.name == "foreign identity") && identity.ID != "" {
				t.Fatal("unavailable identity was selected for injection")
			}
			if tc.dir == deep && (got.Remote != "github.com/Acme/api" || got.RepoEmail != "repo@example.com") {
				t.Fatalf("unexpected repository metadata %+v", got)
			}
		})
	}
	if err := creds.InsertGitIdentity(ctx, state.GitIdentity{
		ID: "acme", Account: account, Name: "Acme", Email: "author@example.com", Secret: native.GitIdentitySecret{GHLogin: "Acme-Dev", GHToken: native.NewGitHubToken("fixture-token")},
	}); err != nil {
		t.Fatal(err)
	}
	for remote, want := range map[string]string{
		"github.com/Acme/api":     "repo",
		"github.com/Acme/other":   "owner",
		"github.com/acme-inc/api": "default",
	} {
		got, err := g.ResolveGitIdentity(ctx, account, session.SessionInfo{ProjectOrigin: remote})
		if err != nil || got.Identity != want {
			t.Fatalf("%s: wanted %s, got %+v (%v)", remote, want, got, err)
		}
	}
	git(t, worktree, "init")
	git(t, worktree, "remote", "add", "origin", "https://github.com/acme-dev/unbound.git")
	for _, info := range []session.SessionInfo{{ProjectOrigin: "github.com/acme-dev/unbound"}, {Directory: worktree}} {
		got, err := g.ResolveGitIdentity(ctx, account, info)
		if err != nil || got.Identity != "acme" || got.Via != "github" {
			t.Fatalf("expected matching GitHub login: %+v (%v)", got, err)
		}
	}
	bind("folder", deep, node, "")
	got, identity, err := g.resolveGitIdentity(ctx, account, session.SessionInfo{Directory: deep}, false)
	if err != nil || got.Identity != "" || got.Via != "folder" || identity.ID != "" {
		t.Fatalf("machine binding did not stop fallback: %+v, %v", got, err)
	}
	if err := creds.DeleteGitIdentityBindings(ctx, account, deep, "another-node", "github.com/Acme/api"); err != nil {
		t.Fatal(err)
	}
	got, err = g.ResolveGitIdentity(ctx, account, session.SessionInfo{Directory: deep, NodeID: "another-node"})
	if err != nil || got.Identity != "owner" || got.Via != "owner" {
		t.Fatalf("expected owner fallback: %+v, %v", got, err)
	}
}

func TestGitIdentityAgentSecrets(t *testing.T) {
	g, home := startCredentialGateway(t)
	ctx := t.Context()
	identity, err := g.CreateGitIdentity(ctx, testBrowserEmail, GitIdentityInput{Name: "Work", Email: "work@example.com"}, native.GitIdentitySecret{GHToken: native.NewGitHubToken("fixture-token")})
	if err != nil {
		t.Fatal(err)
	}
	credential := setEnvCredential(t, g, testBrowserEmail, "account", map[string]string{"APP_TOKEN": "fixture-app", "git_author_name": "wrong", "gh_token": "wrong"}, true)
	owner := session.BrowserActor(testBrowserEmail)
	other := session.BrowserActor("other@example.com")
	testBrowserSession(t, g.auth, other.User, "other")
	for _, tc := range []struct {
		name, transport string
		actor           *session.Actor
		envCount        int
	}{
		{"acp", "acp", &owner, 19},
		{"terminal", "terminal", &owner, 19},
		{"shell", "shell", &owner, 0},
		{"other", "acp", &other, 0},
		{"unbound", "acp", nil, 0},
		{"disabled", "acp", &owner, 0},
	} {
		t.Run(tc.name, func(t *testing.T) {
			if tc.name == "disabled" {
				if err := BindLocalAccount(ctx, g.store, other.User); err != nil {
					t.Fatal(err)
				}
				if _, err := g.store.DB.ExecContext(ctx, "UPDATE users SET disabled=1 WHERE email=?", owner.User); err != nil {
					t.Fatal(err)
				}
			}
			id := "session-" + tc.name
			if err := session.UpsertSession(ctx, g.store.DB, session.SessionInfo{ID: id, Transport: tc.transport, StartedBy: tc.actor, GitIdentity: &identity.ID}); err != nil {
				t.Fatal(err)
			}
			prepared, err := g.agentSecrets(ctx, id, false, true)
			if err != nil || prepared.Env["GH_TOKEN"] != "" {
				t.Fatal("Git token reached the gateway environment map", err)
			}
			path := "/api/sessions/" + id + "/agent-env"
			var got, git network.AgentSecrets
			localCall(t, home, http.MethodGet, path+"?masked=1", nil, &got)
			if len(got.Env) != tc.envCount {
				t.Fatalf("unexpected agent environment size %d", len(got.Env))
			}
			localCall(t, home, http.MethodGet, path+"?git=1&masked=1", nil, &git)
			if git.Env["APP_TOKEN"] != "" || (git.Env["GH_TOKEN"] != "") != (tc.envCount != 0) {
				t.Fatal("Code mode did not receive only the Git identity of its owning agent session")
			}
			if tc.envCount != 0 && (got.Env["GIT_AUTHOR_NAME"] != "Work" || got.Env["GH_TOKEN"] != "fixture-token" ||
				got.Env["git_author_name"] != "" || got.Env["gh_token"] != "" || got.Env["APP_TOKEN"] != "fixture-app" ||
				got.Env["GIT_CONFIG_VALUE_0"] != "" || got.Env["GIT_CONFIG_VALUE_1"] != "!gh auth git-credential" ||
				strings.Join(got.Credentials, ",") != credential+","+identity.ID) {
				t.Fatal("the session did not receive the selected Git identity and approved env connection")
			}
		})
	}
}

func TestGitHubIdentityOrganizationAndSSHRemotes(t *testing.T) {
	g, home := startCredentialGateway(t)
	github := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path != "/user/orgs" {
			http.NotFound(w, r)
			return
		}
		if r.Header.Get("Authorization") == "Bearer fixture-work-token" {
			fmt.Fprint(w, `[{"login":"PhenixSpace"}]`)
			return
		}
		fmt.Fprint(w, `[]`)
	}))
	t.Cleanup(github.Close)
	g.gitHubAPIBase = github.URL
	t.Setenv("GIT_CONFIG_GLOBAL", os.DevNull)
	t.Setenv("GIT_CONFIG_NOSYSTEM", "1")
	ctx := t.Context()
	work, err := g.CreateGitIdentity(ctx, testBrowserEmail, GitIdentityInput{Name: "Work", Email: "work@example.com"},
		native.GitIdentitySecret{GHLogin: "work-user", GHToken: native.NewGitHubToken("fixture-work-token")})
	if err != nil {
		t.Fatal(err)
	}
	personal, err := g.CreateGitIdentity(ctx, testBrowserEmail, GitIdentityInput{Name: "Personal", Email: "personal@example.com"},
		native.GitIdentitySecret{GHLogin: "OlegHQ", GHToken: native.NewGitHubToken("fixture-personal-token")})
	if err != nil {
		t.Fatal(err)
	}
	testBrowserSession(t, g.auth, testBrowserEmail, "owner")
	path := "/api/git-identities/" + work.ID + "/github"
	requestGitIdentity(t, g, "owner", "PUT", path+"/aliases", map[string][]string{"aliases": {" GITHUB-CX2 "}}, 200)
	requestGitIdentity(t, g, "owner", "PUT", path+"/aliases", map[string][]string{"aliases": {"other.example/path"}}, 400)
	dir := gitRepo(t)
	git(t, dir, "remote", "add", "origin", "https://github.com/PhenixSpace/satdb.git")
	actor := session.BrowserActor(testBrowserEmail)
	info := session.SessionInfo{ID: "shared-git-session", Directory: dir, Transport: "acp", StartedBy: &actor}
	if err := session.UpsertSession(ctx, g.store.DB, info); err != nil {
		t.Fatal(err)
	}
	assertToken := func(want string) map[string]string {
		t.Helper()
		var secrets network.AgentSecrets
		localCall(t, home, http.MethodGet, "/api/sessions/"+info.ID+"/agent-env?git=1", nil, &secrets)
		if secrets.Env["GH_TOKEN"] != want {
			t.Fatal("session got the wrong credential")
		}
		return secrets.Env
	}
	assertToken("fixture-work-token")
	git(t, dir, "remote", "set-url", "origin", "git@github.com:oleghq/personal.git")
	assertToken("fixture-personal-token")
	git(t, dir, "remote", "set-url", "origin", "git@github-cx2:PhenixSpace/satdb.git")
	git(t, dir, "remote", "set-url", "--push", "origin", "ssh://git@github-cx2:2222/PhenixSpace/satdb.git")
	git(t, dir, "remote", "add", "other", "git@code.example:company/repo.git")
	values := assertToken("fixture-work-token")
	if values["GH_HOST"] != "github.com" || values["GH_DEBUG"] != "" {
		t.Fatal("GitHub CLI environment was not scoped to github.com with debug disabled")
	}
	var env []string
	for key, value := range values {
		if strings.HasPrefix(key, "GIT_CONFIG_") && strings.Contains(value, "fixture-work-token") {
			t.Fatal("token in Git configuration")
		}
		env = append(env, key+"="+value)
	}
	for _, args := range [][]string{{"origin"}, {"--push", "origin"}, {"other"}} {
		want := "https://github.com/PhenixSpace/satdb.git"
		if args[0] == "other" {
			want = "git@code.example:company/repo.git"
		}
		if got, err := network.GitLineEnv(ctx, dir, env, append([]string{"remote", "get-url"}, args...)...); err != nil || got != want {
			t.Fatalf("git remote %v = %q, want %q (%v)", args, got, want, err)
		}
	}
	if raw := gitIdentityOrigin(ctx, dir); raw != "git@github-cx2:PhenixSpace/satdb.git" {
		t.Fatal("session changed the checkout's git config")
	}
	for i, identity := range []GitIdentityInfo{personal, work} {
		info.ID = fmt.Sprintf("shared-git-session-%d", i)
		info.GitIdentity = &identity.ID
		if err := session.UpsertSession(ctx, g.store.DB, info); err != nil {
			t.Fatal(err)
		}
		assertToken("fixture-" + strings.ToLower(identity.Name) + "-token")
	}
	requestGitIdentity(t, g, "owner", "DELETE", path, nil, 200)
	assertToken("")
	row, err := g.store.Credentials().GitIdentity(ctx, testBrowserEmail, work.ID)
	if err != nil || row.Secret.GHLogin != "work-user" || row.Secret.Generation != 3 || len(row.Secret.GHSSHAliases) != 1 {
		t.Fatal("disconnect did not advance the replicated credential generation and preserve the identity")
	}
}

func TestGitIdentitySignsRealCommit(t *testing.T) {
	git, err := exec.LookPath("git")
	if err != nil {
		t.Skip("git is not installed")
	}
	if _, err := exec.LookPath("ssh-keygen"); err != nil {
		t.Skip("ssh-keygen is not installed")
	}
	ctx, cancel := context.WithTimeout(t.Context(), 15*time.Second)
	defer cancel()
	root := t.TempDir()
	home := filepath.Join(root, "home with a 'quote'")
	global := filepath.Join(root, "hostile.gitconfig")
	if err := os.WriteFile(global, []byte("[user]\nname = Wrong Host\nemail = wrong@example.com\nsigningkey = wrong\n[gpg]\nformat = openpgp\n[commit]\ngpgsign = false\n"), 0o600); err != nil {
		t.Fatal(err)
	}
	private, public, err := native.GenerateGitIdentityKey()
	if err != nil {
		t.Fatal(err)
	}
	body, err := (native.GitIdentitySecret{SSHPrivate: private, SSHPublic: public}).EncodeLegacyCell()
	if err != nil {
		t.Fatal(err)
	}
	material, err := native.DecodeLegacyGitDelivery(body)
	if err != nil {
		t.Fatal(err)
	}
	identity := state.GitIdentityDelivery{ID: "identity", Name: "Agent Work", Email: "work@example.com", Material: material}
	values, err := gitIdentityEnv(ctx, home, "", "", identity)
	if err != nil {
		t.Fatal(err)
	}
	var env []string
	for _, entry := range os.Environ() {
		if !strings.HasPrefix(strings.ToUpper(entry), "GIT_") {
			env = append(env, entry)
		}
	}
	env = append(env, "GIT_CONFIG_GLOBAL="+global, "GIT_CONFIG_NOSYSTEM=1")
	for k, v := range values.Merge(nil) {
		env = append(env, k+"="+v)
	}
	run := func(args ...string) string {
		t.Helper()
		cmd := exec.CommandContext(ctx, git, args...)
		cmd.Dir, cmd.Env = root, env
		out, err := cmd.CombinedOutput()
		if err != nil {
			t.Fatalf("git %v: %v\n%s", args, err, out)
		}
		return strings.TrimSpace(string(out))
	}
	run("init", "-q")
	run("commit", "-q", "--allow-empty", "-m", "signed")
	if got := run("log", "-1", "--format=%an <%ae>|%cn <%ce>"); got != "Agent Work <work@example.com>|Agent Work <work@example.com>" {
		t.Fatal(got)
	}
	signers := filepath.Join(root, "allowed_signers")
	if err := os.WriteFile(signers, []byte(identity.Email+" "+public+"\n"), 0o600); err != nil {
		t.Fatal(err)
	}
	run("-c", "gpg.ssh.allowedSignersFile="+filepath.ToSlash(signers), "verify-commit", "HEAD")
	key := filepath.Join(home, "git-identities", identity.ID, fmt.Sprintf("%x", private.Digest()), "id_ed25519")
	if stat, err := os.Stat(key); err != nil || runtime.GOOS != "windows" && stat.Mode().Perm() != 0o600 {
		t.Fatalf("expected private key at the content-addressed path: %v, %v", stat, err)
	}
}

func TestGitIdentityRoutes(t *testing.T) {
	g, origin := identityGateway(t, t.TempDir(), nil)
	testBrowserSession(t, g.auth, testBrowserEmail, "git-owner")
	testBrowserSession(t, g.auth, "member@example.com", "git-member")
	dir := gitRepo(t)
	git(t, dir, "remote", "add", "origin", "git@code.example:acme/api.git")
	handler := g.Handler()
	call := func(token, method, path string, input any, want int) []byte {
		t.Helper()
		body, err := json.Marshal(input)
		if err != nil {
			t.Fatal(err)
		}
		r := httptest.NewRequest(method, origin.String()+path, bytes.NewReader(body))
		r.Header.Set("Origin", origin.String())
		r.AddCookie(&http.Cookie{Name: "agentpack_session", Value: token})
		w := httptest.NewRecorder()
		handler.ServeHTTP(w, r)
		if w.Code != want {
			t.Fatalf("%s %s: got HTTP %d, want %d\n%s", method, path, w.Code, want, w.Body)
		}
		return w.Body.Bytes()
	}
	request := func(method, path string, input any, want int) []byte {
		t.Helper()
		call("git-member", method, path, input, http.StatusForbidden)
		return call("git-owner", method, path, input, want)
	}
	const identities = "/api/git-identities"
	const bindings = "/api/git-identity-bindings"
	resolved := "/api/git-identity?path=" + url.QueryEscape(dir)
	read := func(body []byte, into any) {
		t.Helper()
		if err := json.Unmarshal(body, into); err != nil {
			t.Fatal(err)
		}
	}

	var created GitIdentityInfo
	read(request("POST", identities, GitIdentityInput{Label: "Work", Name: "Work User", Email: "work@example.com", Key: "create"}, 200), &created)
	if created.ID == "" || created.Key == nil || created.Key.Fingerprint == "" || !strings.HasPrefix(created.Key.PublicKey, "ssh-ed25519 ") {
		t.Fatalf("invalid create response %+v", created)
	}
	idPath := identities + "/" + created.ID
	request("PATCH", idPath, map[string]string{"name": "Updated"}, 200)
	request("PUT", identities+"/default", map[string]string{"id": created.ID}, 200)
	request("POST", idPath+"/key", map[string]bool{}, 200)
	request("PUT", bindings, map[string]any{"path": dir, "scope": "owner", "identity": created.ID}, 200)
	request("PUT", bindings, map[string]any{"path": dir, "scope": "repo", "identity": created.ID, "replace": true}, 200)
	request("PUT", bindings, map[string]any{"path": dir, "scope": "folder", "identity": ""}, 200)

	if err := g.store.Credentials().UpdateGitIdentitySecret(t.Context(), testBrowserEmail, created.ID, func(s *native.GitIdentitySecret) error {
		s.GHLogin, s.GHToken, s.GHVerifiedEmails = "fixture-user", native.NewGitHubToken("fixture-secret-token"), []string{"work@example.com"}
		return nil
	}); err != nil {
		t.Fatal(err)
	}
	var listing struct {
		Default    string
		Identities []GitIdentityInfo
		Bindings   []state.GitIdentityBinding
	}
	body := request("GET", identities, nil, 200)
	read(body, &listing)
	if bytes.Contains(body, []byte("fixture-secret-token")) || bytes.Contains(body, []byte("PRIVATE KEY")) {
		t.Fatal("private credentials escaped the API")
	}
	if listing.Default != created.ID || len(listing.Identities) != 1 || len(listing.Bindings) != 2 {
		t.Fatalf("unexpected listing %+v", listing)
	}
	got := listing.Identities[0]
	if got.Name != "Updated" || got.Uses != 1 || got.Key == nil || got.Key.Fingerprint == created.Key.Fingerprint || got.GitHub == nil || got.GitHub.Login != "fixture-user" {
		t.Fatalf("unexpected identity %+v", got)
	}
	var picked ResolvedGitIdentity
	read(request("GET", resolved, nil, 200), &picked)
	if picked.Via != "folder" || picked.Identity != "" || picked.Remote != "code.example/acme/api" {
		t.Fatalf("unexpected folder resolution %+v", picked)
	}
	request("DELETE", bindings, map[string]string{"path": dir}, 200)
	picked = ResolvedGitIdentity{}
	read(request("GET", resolved, nil, 200), &picked)
	if picked.Via != "default" || picked.Identity != created.ID {
		t.Fatalf("bindings not deleted: %+v", picked)
	}

	owner := session.BrowserActor(testBrowserEmail)
	id := "session-giti"
	if err := session.UpsertSession(t.Context(), g.store.DB, session.SessionInfo{ID: id, Directory: dir, StartedBy: &owner, GitIdentity: &created.ID}); err != nil {
		t.Fatal(err)
	}
	sessionPath := "/api/sessions/" + id + "/git-identity"
	read(request("GET", sessionPath, nil, 200), &picked)
	if picked.Via != "session" || picked.Identity != created.ID {
		t.Fatalf("unexpected session resolution %+v", picked)
	}
	request("PUT", bindings, map[string]any{"path": dir, "scope": "repo", "identity": created.ID}, 200)
	request("DELETE", idPath, nil, 200)
	listing.Identities = nil
	listing.Bindings = nil
	listing.Default = ""
	read(request("GET", identities, nil, 200), &listing)
	if listing.Default != "" || len(listing.Identities) != 0 || len(listing.Bindings) != 0 {
		t.Fatalf("delete left a reference: %+v", listing)
	}
	picked = ResolvedGitIdentity{}
	read(request("GET", sessionPath, nil, 200), &picked)
	if picked.Via != "session" || picked.Identity != created.ID {
		t.Fatalf("deleted session choice lost its reason: %+v", picked)
	}
}

func TestGitIdentityPaste(t *testing.T) {
	private, public, err := native.GenerateGitIdentityKey()
	if err != nil {
		t.Fatal(err)
	}
	var keyPEM bytes.Buffer
	if err := private.WriteLegacyTransfer(&keyPEM); err != nil {
		t.Fatal(err)
	}
	_, key, err := ed25519.GenerateKey(rand.Reader)
	if err != nil {
		t.Fatal(err)
	}
	block, err := ssh.MarshalPrivateKeyWithPassphrase(key, "", []byte("fixture"))
	if err != nil {
		t.Fatal(err)
	}
	g, origin := identityGateway(t, t.TempDir(), nil)
	testBrowserSession(t, g.auth, testBrowserEmail, "git-owner")
	input := map[string]string{"name": "Work", "email": "work@example.com", "key": "paste", "private_key": strings.ReplaceAll(keyPEM.String(), "\n", "\r\n")}
	info := decodeGitIdentity[GitIdentityInfo](t, requestGitIdentity(t, g, "git-owner", "POST", gitIdentitiesAPI, input, 200))
	row, err := g.gitCredentials().GitIdentity(t.Context(), testBrowserEmail, info.ID)
	if err != nil || row.Secret.SSHPrivate != private || info.Key == nil || info.Key.PublicKey != public {
		t.Fatal("paste did not retain the normalized key and public metadata", err)
	}
	input["private_key"] = string(pem.EncodeToMemory(block))
	body, err := json.Marshal(input)
	if err != nil {
		t.Fatal(err)
	}
	r := httptest.NewRequest("POST", origin.String()+"/api/git-identities", bytes.NewReader(body))
	r.Header.Set("Origin", origin.String())
	r.AddCookie(&http.Cookie{Name: "agentpack_session", Value: "git-owner"})
	w := httptest.NewRecorder()
	g.Handler().ServeHTTP(w, r)
	if w.Code != 400 || !strings.Contains(w.Body.String(), "passphrase") || strings.Contains(w.Body.String(), "PRIVATE KEY") {
		t.Fatalf("unexpected encrypted-key response HTTP %d", w.Code)
	}
}

func TestGitIdentitySessionStartAndRestart(t *testing.T) {
	home := t.TempDir()
	g, origin := identityGateway(t, home, nil)
	testBrowserSession(t, g.auth, testBrowserEmail, "git-owner")
	testBrowserSession(t, g.auth, "member@example.com", "git-member")
	dir := t.TempDir()
	g.options.Start = func(ctx context.Context, info session.SessionInfo, _ string) (string, error) {
		info.ID = "session-giti"
		return info.ID, session.UpsertSession(ctx, g.store.DB, info)
	}
	identity, err := g.CreateGitIdentity(t.Context(), testBrowserEmail, GitIdentityInput{Name: "Work", Email: "work@example.com"}, native.GitIdentitySecret{})
	if err != nil {
		t.Fatal(err)
	}
	gateway := g.Handler()
	request := func(token, path string, input any, want int) {
		t.Helper()
		body, err := json.Marshal(input)
		if err != nil {
			t.Fatal(err)
		}
		r := httptest.NewRequest("POST", origin.String()+path, bytes.NewReader(body))
		r.Header.Set("Origin", origin.String())
		r.AddCookie(&http.Cookie{Name: "agentpack_session", Value: token})
		w := httptest.NewRecorder()
		gateway.ServeHTTP(w, r)
		if w.Code != want {
			t.Fatalf("%s: HTTP %d, want %d\n%s", path, w.Code, want, w.Body)
		}
	}
	request("git-owner", "/api/sessions", chatStartRequest{Directory: dir, Harness: "claude", Mode: "default", Transport: "terminal", GitIdentity: &identity.ID}, 200)
	assertOverride := func(ctx context.Context, want string) {
		t.Helper()
		row, err := session.StoredSession(ctx, g.store.Reader, "session-giti")
		if err != nil || row.GitIdentity == nil || *row.GitIdentity != want {
			t.Errorf("expected persisted session override %q, got %+v (%v)", want, row.GitIdentity, err)
		}
	}
	assertOverride(t.Context(), identity.ID)
	seen := make(chan string, 3)
	worker := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		row, err := session.StoredSession(r.Context(), g.store.Reader, "session-giti")
		if err != nil || row.GitIdentity == nil {
			http.Error(w, "missing override", 500)
			return
		}
		seen <- *row.GitIdentity
		network.WriteJSON(w, struct{}{})
	}))
	defer worker.Close()
	record := network.WorkerRecord{ID: "session-giti", Address: worker.Listener.Addr().String(), Secret: strings.Repeat("x", 64)}
	workerDir := filepath.Join(home, "network", "sessions", record.ID)
	if err := os.MkdirAll(workerDir, 0o700); err != nil {
		t.Fatal(err)
	}
	if err := network.PublishWorkerEndpoint(workerDir, record); err != nil {
		t.Fatal(err)
	}
	const path = "/api/sessions/session-giti/restart"
	old := map[string]string{"git_identity": "", "operation_id": "operation-old-0000"}
	request("git-member", path, old, 403)
	request("git-owner", path, old, 200)
	request("git-owner", path, map[string]string{"git_identity": identity.ID}, 200)
	request("git-owner", path, old, 200)
	for _, want := range []string{"", identity.ID, identity.ID} {
		select {
		case got := <-seen:
			if got != want {
				t.Fatalf("worker saw override %q, want %q", got, want)
			}
		default:
			t.Fatal("worker restart was not requested")
		}
	}
	assertOverride(t.Context(), identity.ID)
}
