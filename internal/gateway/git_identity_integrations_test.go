package gateway

import (
	"bytes"
	"context"
	"crypto/ed25519"
	"crypto/rand"
	"database/sql"
	"encoding/json"
	"encoding/pem"
	"errors"
	"io"
	"net/http"
	"net/http/httptest"
	"net/url"
	"os"
	"path/filepath"
	"runtime"
	"slices"
	"strings"
	"sync/atomic"
	"testing"
	"time"

	"golang.org/x/crypto/ssh"

	"github.com/olegpustovit/agentpack/internal/gateway/mesh"
	"github.com/olegpustovit/agentpack/internal/native"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state"
)

const gitIdentitiesAPI = "/api/git-identities"

func finishedLogin(t *testing.T, attempt *loginAttempt) loginStep {
	t.Helper()
	select {
	case <-attempt.done:
	case <-time.After(10 * time.Second):
		t.Fatal("sign-in did not end")
	}
	return attempt.current()
}

func requestGitIdentity(t *testing.T, g *Gateway, token, method, path string, input any, want int) []byte {
	t.Helper()
	var body io.Reader
	if input != nil {
		data, err := json.Marshal(input)
		if err != nil {
			t.Fatal(err)
		}
		body = bytes.NewReader(data)
	}
	r := httptest.NewRequest(method, g.origin.String()+path, body)
	r.Header.Set("Origin", g.origin.String())
	r.AddCookie(&http.Cookie{Name: "agentpack_session", Value: token})
	w := httptest.NewRecorder()
	g.Handler().ServeHTTP(w, r)
	if w.Code != want {
		t.Fatalf("%s %s: got HTTP %d, want %d\n%s", method, path, w.Code, want, w.Body)
	}
	if bytes.Contains(w.Body.Bytes(), []byte("fixture-github-token")) || bytes.Contains(w.Body.Bytes(), []byte("PRIVATE KEY-----")) {
		t.Fatal("git identity API exposed a credential")
	}
	return w.Body.Bytes()
}

func decodeGitIdentity[T any](t *testing.T, body []byte) T {
	t.Helper()
	var value T
	if err := json.Unmarshal(body, &value); err != nil {
		t.Fatal(err)
	}
	return value
}

func fakeIdentityGH(t *testing.T, script string) string {
	t.Helper()
	if runtime.GOOS == "windows" {
		t.Skip("fake gh is a shell script")
	}
	dir := t.TempDir()
	t.Setenv("AP_TEST_GH", dir)
	exe := filepath.Join(dir, "gh")
	if err := os.WriteFile(exe, []byte("#!/bin/sh\nset -eu\n"+script), 0700); err != nil {
		t.Fatal(err)
	}
	return exe
}

func TestGitIdentityGitHubLoginAndKeys(t *testing.T) {
	checkGitIdentityGitHubLoginAndKeys(t, nil)
}

func checkGitIdentityGitHubLoginAndKeys(t *testing.T, prepare func(*Gateway)) {
	t.Helper()
	g, _ := identityGateway(t, t.TempDir(), nil)
	if prepare != nil {
		prepare(g)
	}
	testBrowserSession(t, g.auth, testBrowserEmail, "owner")
	testBrowserSession(t, g.auth, "member@example.com", "member")
	t.Setenv("GH_TOKEN", "ambient-gh")
	t.Setenv("GITHUB_TOKEN", "ambient-github")
	t.Setenv("GH_CONFIG_DIR", t.TempDir())
	t.Setenv("GH_HOST", "enterprise.example")
	g.ghBinary = fakeIdentityGH(t, `
[ "$GH_HOST" = github.com ] && [ -z "$GITHUB_TOKEN" ] && [ "$GH_PROMPT_DISABLED" = 1 ] || exit 91
case "$*" in
	"auth login --hostname github.com --web --git-protocol ssh --skip-ssh-key --scopes admin:public_key,admin:ssh_signing_key,user:email,read:packages --insecure-storage")
		[ -z "$GH_TOKEN" ] || exit 92
		printf '%s' "$GH_CONFIG_DIR" > "$AP_TEST_GH/config-dir"
		printf '%s\n' "Docs https://gh.io/other" "First copy your one-time code: WXYZ-9876" "Open this URL to continue in your web browser: https://github.com/login/device"
		;;
	"auth token --hostname github.com")
		[ -z "$GH_TOKEN" ] && [ "$GH_CONFIG_DIR" = "$(cat "$AP_TEST_GH/config-dir")" ] || exit 93
		printf '%s\n' fixture-github-token
		;;
	*)
		[ "$GH_TOKEN" = fixture-github-token ] || exit 94
		case "$*" in
			"api user --include") printf 'HTTP/2.0 200 OK\r\nX-OAuth-Scopes: repo, read:org, read:packages\r\n\r\n'; printf '%s\n' '{"id":42,"login":"fixture-user","name":"Fixture User"}';;
			"api user/emails --paginate --slurp") printf '%s\n' '[[{"email":"verified@example.com","primary":true,"verified":true,"visibility":"private"}],[{"email":"unverified@example.com"}]]';;
			"ssh-key add "*)
				[ "$4" = --type ] && [ "$6" = --title ] && [ -s "$3" ] || exit 95
				printf '%s\n' "$5 $7" >> "$AP_TEST_GH/events"
				;;
			"api user/keys --paginate --slurp")
				read -r type prefix id < "$AP_TEST_GH/events"
				printf '[[{"id":11,"title":"agentpack %s"},{"id":99,"title":"other key"}]]\n' "$id"
				;;
			"api user/ssh_signing_keys --paginate --slurp")
				read -r type prefix id < "$AP_TEST_GH/events"
				printf '[[{"id":22,"title":"agentpack %s"}]]\n' "$id"
				;;
			"api -X DELETE user/keys/11"|"api -X DELETE user/ssh_signing_keys/22")
				printf '%s\n' "$*" >> "$AP_TEST_GH/events"
				;;
			"api repos/acme/api --jq .permissions.push")
				printf '%s\n' "push" >> "$AP_TEST_GH/events"
				printf '%s\n' false
				;;
			"api repos/acme/unknown --jq .permissions.push") exit 97;;
			*) exit 96;;
		esac
		;;
esac
`)
	loginURL := gitIdentitiesAPI + "/github/login"
	requestGitIdentity(t, g, "member", "POST", loginURL, map[string]string{"method": "browser"}, 403)
	requestGitIdentity(t, g, "owner", "POST", loginURL, map[string]any{"method": "browser", "scopes": []string{"read:packages --web"}}, 400)
	step := decodeGitIdentity[loginStep](t, requestGitIdentity(t, g, "owner", "POST", loginURL,
		map[string]any{"method": "browser", "scopes": []string{"read:packages", "user:email", "read:packages"}}, 200))
	if step.URL != "https://github.com/login/device" || step.Code != "WXYZ-9876" {
		t.Fatalf("unexpected device flow: %+v", step)
	}
	attempt := g.gitHubLoginStep(testBrowserEmail, step.ID)
	if attempt == nil || finishedLogin(t, attempt.attempt).State != "done" {
		t.Fatal("GitHub sign-in did not finish")
	}
	if g.gitHubLoginStep("another-owner@example.com", step.ID) != nil {
		t.Fatal("the sign-in was visible under a different account")
	}
	configDir, err := os.ReadFile(filepath.Join(os.Getenv("AP_TEST_GH"), "config-dir"))
	if err != nil {
		t.Fatal(err)
	}
	if _, err := os.Stat(string(configDir)); !errors.Is(err, os.ErrNotExist) {
		t.Fatal("GitHub sign-in left its temporary configuration on disk")
	}
	finishedURL := loginURL + "/" + step.ID
	step = decodeGitIdentity[loginStep](t, requestGitIdentity(t, g, "owner", "GET", finishedURL, nil, 200))
	profile := decodeGitIdentity[native.GitHubProfile](t, requestGitIdentity(t, g, "owner", "GET", finishedURL+"/profile", nil, 200))
	if step.State != "done" || profile.Login != "fixture-user" || profile.Name != "Fixture User" ||
		!slices.Equal(profile.Emails, []string{"verified@example.com"}) || profile.Noreply != "42+fixture-user@users.noreply.github.com" || !profile.Private {
		t.Fatalf("unexpected completed sign-in: %s %+v", step.State, profile)
	}
	input := GitIdentityInput{Name: profile.Name, Email: profile.Emails[0], Key: "create", GitHubLogin: step.ID, Upload: true}
	identity := decodeGitIdentity[GitIdentityInfo](t, requestGitIdentity(t, g, "owner", "POST", gitIdentitiesAPI, input, 200))
	if identity.GitHub == nil || identity.GitHub.Login != profile.Login || identity.Key == nil || !identity.Key.OnGitHub {
		t.Fatalf("identity did not publish its key: %+v", identity)
	}
	row, err := g.gitCredentials().GitIdentity(t.Context(), testBrowserEmail, identity.ID)
	if err != nil || row.Sealed != (prepare != nil) || row.Secret.Generation != 1 || row.Secret.GHToken != native.NewGitHubToken("fixture-github-token") {
		t.Fatal("identity did not retain the GitHub token")
	}
	if !slices.Equal(identity.GitHub.Scopes, []string{"repo", "read:org", "read:packages"}) {
		t.Fatalf("identity did not record the granted scopes: %v", identity.GitHub.Scopes)
	}
	input.GitHubLogin, input.Upload = "", false
	second := decodeGitIdentity[GitIdentityInfo](t, requestGitIdentity(t, g, "owner", "POST", gitIdentitiesAPI, input, 200))
	requestGitIdentity(t, g, "owner", "PUT", gitIdentitiesAPI+"/"+second.ID+"/github", map[string]string{"github_login": step.ID}, 200)
	if row, err := g.gitCredentials().GitIdentity(t.Context(), testBrowserEmail, second.ID); err != nil ||
		row.Sealed != (prepare != nil) || row.Secret.Generation != 2 || row.Secret.GHToken != native.NewGitHubToken("fixture-github-token") || !slices.Equal(row.Secret.GHScopes, []string{"repo", "read:org", "read:packages"}) {
		t.Fatalf("signing in again did not update the identity in place: %v", err)
	}
	requestGitIdentity(t, g, "owner", "POST", gitIdentitiesAPI+"/"+second.ID+"/github/keys", nil, 200)
	requestGitIdentity(t, g, "owner", "POST", gitIdentitiesAPI+"/"+second.ID+"/key", map[string]bool{"upload": true}, 200)

	dir := gitRepo(t)
	git(t, dir, "remote", "add", "origin", "git@github.com:Acme/Api.git")
	for _, id := range []string{identity.ID, identity.ID, second.ID} {
		got, err := g.ResolveGitIdentity(t.Context(), testBrowserEmail, session.SessionInfo{Directory: dir, GitIdentity: &id})
		if err != nil || got.CanPush == nil || *got.CanPush {
			t.Fatalf("unexpected can_push result: %+v, %v", got, err)
		}
	}
	git(t, dir, "remote", "set-url", "origin", "git@github.com:acme/unknown.git")
	got, err := g.ResolveGitIdentity(t.Context(), testBrowserEmail, session.SessionInfo{Directory: dir, GitIdentity: &identity.ID})
	if err != nil || got.CanPush != nil {
		t.Fatalf("failed GitHub check should leave can_push unset: %+v, %v", got, err)
	}

	requestGitIdentity(t, g, "owner", "DELETE", gitIdentitiesAPI+"/"+identity.ID+"?remove_github_key=true", nil, 200)
	requestGitIdentity(t, g, "owner", "DELETE", finishedURL, nil, 200)
	requestGitIdentity(t, g, "owner", "GET", finishedURL+"/profile", nil, 410)
	events, err := os.ReadFile(filepath.Join(os.Getenv("AP_TEST_GH"), "events"))
	if err != nil {
		t.Fatal(err)
	}
	if want := strings.Join([]string{
		"authentication agentpack " + identity.ID, "signing agentpack " + identity.ID,
		"authentication agentpack " + second.ID, "signing agentpack " + second.ID,
		"authentication agentpack " + second.ID, "signing agentpack " + second.ID,
		"push", "push", "api -X DELETE user/keys/11", "api -X DELETE user/ssh_signing_keys/22", "",
	}, "\n"); string(events) != want {
		t.Fatalf("unexpected GitHub operations: %s", events)
	}
}

func TestLegacyGitIdentityGitHubKeyRemoval(t *testing.T) {
	checkGitIdentityGitHubKeyRemoval(t, nil)
}

func checkGitIdentityGitHubKeyRemoval(t *testing.T, prepare func(*Gateway)) {
	t.Helper()
	g, _ := identityGateway(t, t.TempDir(), nil)
	if prepare != nil {
		prepare(g)
	}
	const owner, other, otherEmail = "owner", "member", "member@example.com"
	testBrowserSession(t, g.auth, testBrowserEmail, owner)
	testBrowserSession(t, g.auth, otherEmail, other)
	g.ghBinary = fakeIdentityGH(t, `
[ "$GH_TOKEN" = fixture-github-token ] && [ -z "$GITHUB_TOKEN" ] && [ "$GH_HOST" = github.com ] || exit 91
id=$(cat "$AP_TEST_GH/identity")
printf '%s\n' "$*" >> "$AP_TEST_GH/calls"
case "$*" in
	"api user/keys --paginate --slurp")
		if [ -e "$AP_TEST_GH/auth-removed" ]; then
			printf '[[]]\n'
		else
			printf '[[{"id":11,"title":"agentpack %s"},{"id":99,"title":"agentpack %s-extra"},{"id":0,"title":"agentpack %s"}]]\n' "$id" "$id" "$id"
		fi
		;;
	"api user/ssh_signing_keys --paginate --slurp") printf '[[{"id":22,"title":"agentpack %s"}]]\n' "$id";;
	"api -X DELETE user/keys/11") touch "$AP_TEST_GH/auth-removed";;
	"api -X DELETE user/ssh_signing_keys/22")
		if [ ! -e "$AP_TEST_GH/allow-signing-delete" ]; then
			printf '%s\n' "$GH_TOKEN" >&2
			exit 92
		fi
		;;
	*) exit 93;;
esac
`)
	t.Setenv("GH_TOKEN", "ambient-gh")
	t.Setenv("GITHUB_TOKEN", "ambient-github")
	ctx, creds := t.Context(), g.store.Credentials()
	create := func(account string, secret native.GitIdentitySecret) GitIdentityInfo {
		t.Helper()
		info, err := g.CreateGitIdentity(ctx, account, GitIdentityInput{Name: "Fixture", Email: "fixture@example.test"}, secret)
		if err != nil {
			t.Fatal(err)
		}
		return info
	}
	identity := create(testBrowserEmail, native.GitIdentitySecret{GHToken: native.NewGitHubToken("fixture-github-token"), GHLogin: "fixture", KeyOnGitHub: true})
	noToken := create(testBrowserEmail, native.GitIdentitySecret{})
	foreign := create(otherEmail, native.GitIdentitySecret{GHToken: native.NewGitHubToken("fixture-github-token"), GHLogin: "fixture"})
	fixture := os.Getenv("AP_TEST_GH")
	if err := os.WriteFile(filepath.Join(fixture, "identity"), []byte(identity.ID), 0600); err != nil {
		t.Fatal(err)
	}
	if err := creds.SetGitIdentityDefault(ctx, testBrowserEmail, identity.ID); err != nil {
		t.Fatal(err)
	}
	if err := creds.SetGitIdentityBinding(ctx, testBrowserEmail, state.GitIdentityBinding{Scope: "owner", Target: "github.com/fixture", IdentityID: identity.ID}, nil); err != nil {
		t.Fatal(err)
	}
	metadata, err := creds.GitIdentityMetadata(ctx, testBrowserEmail, identity.ID)
	if err != nil || metadata.Sealed != (prepare != nil) {
		t.Fatal("unexpected Git credential fixture format", err)
	}
	readCell := func() []byte {
		t.Helper()
		var value []byte
		if err := g.store.Reader.QueryRowContext(ctx, "SELECT secret FROM git_identities WHERE account=? AND id=?", testBrowserEmail, identity.ID).Scan(&value); err != nil {
			t.Fatal(err)
		}
		return value
	}
	before := readCell()
	path := gitIdentitiesAPI + "/" + identity.ID + "?remove_github_key=true"
	requestGitIdentity(t, g, other, http.MethodDelete, path, nil, http.StatusForbidden)
	requestGitIdentity(t, g, owner, http.MethodDelete, gitIdentitiesAPI+"/"+foreign.ID+"?remove_github_key=true", nil, http.StatusNotFound)
	requestGitIdentity(t, g, owner, http.MethodDelete, gitIdentitiesAPI+"/"+noToken.ID+"?remove_github_key=true", nil, http.StatusBadRequest)
	if _, err := os.Stat(filepath.Join(fixture, "calls")); !errors.Is(err, os.ErrNotExist) {
		t.Fatal("an ineligible removal called GitHub", err)
	}
	requestGitIdentity(t, g, owner, http.MethodDelete, path, nil, http.StatusInternalServerError)
	if !bytes.Equal(before, readCell()) {
		t.Fatal("partial provider failure changed the stored credential")
	}
	if id, err := creds.GitIdentityDefault(ctx, testBrowserEmail); err != nil || id != identity.ID {
		t.Fatal("partial provider failure removed the default", err)
	}
	if bindings, err := creds.GitIdentityBindings(ctx, testBrowserEmail); err != nil || len(bindings) != 1 || bindings[0].IdentityID != identity.ID {
		t.Fatal("partial provider failure removed the binding", err)
	}
	if err := os.WriteFile(filepath.Join(fixture, "allow-signing-delete"), nil, 0600); err != nil {
		t.Fatal(err)
	}
	requestGitIdentity(t, g, owner, http.MethodDelete, path, nil, http.StatusOK)
	if _, err := creds.GitIdentityMetadata(ctx, testBrowserEmail, identity.ID); !errors.Is(err, sql.ErrNoRows) {
		t.Fatal("successful removal left the Git identity", err)
	}
	if id, err := creds.GitIdentityDefault(ctx, testBrowserEmail); err != nil || id != "" {
		t.Fatal("successful removal left the default", err)
	}
	if bindings, err := creds.GitIdentityBindings(ctx, testBrowserEmail); err != nil || len(bindings) != 0 {
		t.Fatal("successful removal left the binding", err)
	}
	calls, err := os.ReadFile(filepath.Join(fixture, "calls"))
	if err != nil {
		t.Fatal(err)
	}
	if want := strings.Join([]string{
		"api user/keys --paginate --slurp",
		"api -X DELETE user/keys/11",
		"api user/ssh_signing_keys --paginate --slurp",
		"api -X DELETE user/ssh_signing_keys/22",
		"api user/keys --paginate --slurp",
		"api user/ssh_signing_keys --paginate --slurp",
		"api -X DELETE user/ssh_signing_keys/22", "",
	}, "\n"); string(calls) != want {
		t.Fatalf("unexpected provider operations: %s", calls)
	}
}

func TestGitIdentityMachineImport(t *testing.T) {
	checkGitIdentityMachineImport(t, nil)
}

func checkGitIdentityMachineImport(t *testing.T, prepare func(*Gateway)) {
	t.Helper()
	g, _ := identityGateway(t, t.TempDir(), nil)
	peer, _ := identityGateway(t, t.TempDir(), nil)
	g.options.Library.Store, peer.options.Library.Store = replicaStore(t), replicaStore(t)
	if prepare != nil {
		prepare(g)
	}
	testBrowserSession(t, g.auth, testBrowserEmail, "owner")
	testBrowserSession(t, g.auth, "member@example.com", "member")
	testBrowserSession(t, peer.auth, testBrowserEmail, "owner")
	testBrowserSession(t, peer.auth, "member@example.com", "member")
	localID, err := g.nodeID(t.Context())
	if err != nil {
		t.Fatal(err)
	}
	peerID := "fake-peer"
	if err := g.options.Library.Store.EnrollPeer(peerID); err != nil {
		t.Fatal(err)
	}
	if err := peer.options.Library.Store.EnrollPeer("fake-client"); err != nil {
		t.Fatal(err)
	}
	if err := peer.options.Library.Store.EnrollOwnMachine("unenrolled-mesh"); err != nil {
		t.Fatal(err)
	}
	home := t.TempDir()
	t.Setenv("HOME", home)
	t.Setenv("USERPROFILE", home)
	t.Setenv("GIT_CONFIG_GLOBAL", filepath.Join(home, ".gitconfig"))
	t.Setenv("GIT_CONFIG_COUNT", "0")
	sshDir := filepath.Join(home, ".ssh")
	if err := os.Mkdir(sshDir, 0700); err != nil {
		t.Fatal(err)
	}
	git(t, home, "config", "--global", "user.name", "Machine Owner")
	git(t, home, "config", "--global", "user.email", "owner@example.com")
	private, public, err := native.GenerateGitIdentityKey()
	if err != nil {
		t.Fatal(err)
	}
	var keyPEM bytes.Buffer
	if err := private.WriteLegacyTransfer(&keyPEM); err != nil {
		t.Fatal(err)
	}
	pub, encrypted, err := ed25519.GenerateKey(rand.Reader)
	if err != nil {
		t.Fatal(err)
	}
	block, err := ssh.MarshalPrivateKeyWithPassphrase(encrypted, "", []byte("fixture"))
	if err != nil {
		t.Fatal(err)
	}
	encryptedPublic, err := ssh.NewPublicKey(pub)
	if err != nil {
		t.Fatal(err)
	}
	path := filepath.Join(sshDir, "device")
	outside := filepath.Join(home, "outside")
	for file, data := range map[string]string{
		path: keyPEM.String(), path + ".pub": public + " comment\n", outside: keyPEM.String(),
		filepath.Join(sshDir, "broken.pub"):    public,
		filepath.Join(sshDir, "encrypted"):     string(pem.EncodeToMemory(block)),
		filepath.Join(sshDir, "encrypted.pub"): string(ssh.MarshalAuthorizedKey(encryptedPublic)),
		filepath.Join(sshDir, "outside.pub"):   public,
	} {
		if err := os.WriteFile(file, []byte(data), 0600); err != nil {
			t.Fatal(err)
		}
	}
	g.ghBinary = fakeIdentityGH(t, `
case "$*" in
	"api user --jq .login") printf '%s\n' machine-user;;
	"api user/keys --paginate --slurp") printf '[[{"key":"%s"}]]\n' "$AP_TEST_PUBLIC_KEY";;
	*) exit 1;;
esac
`)
	t.Setenv("AP_TEST_PUBLIC_KEY", public)
	if err := os.Symlink(outside, filepath.Join(sshDir, "outside")); err != nil {
		t.Fatal(err)
	}

	scanURL := gitIdentitiesAPI + "/scan"
	requestGitIdentity(t, g, "member", "GET", scanURL, nil, 403)
	scan := decodeGitIdentity[scannedGitIdentity](t, requestGitIdentity(t, g, "owner", "GET", scanURL, nil, 200))
	if scan.Name != "Machine Owner" || scan.Email != "owner@example.com" || scan.GitHub != "machine-user" || len(scan.Keys) != 4 {
		t.Fatalf("unexpected machine scan %+v", scan)
	}
	for i, state := range []string{"unreadable", "importable", "passphrase", "unreadable"} {
		if key := scan.Keys[i]; key.State != state || key.OnGitHub == nil || *key.OnGitHub != (i != 2) {
			t.Fatalf("unexpected SSH key scan %+v", key)
		}
	}
	if scan.Keys[1].Path != path || scan.Keys[1].Fingerprint != native.SSHKeyFingerprint(public) {
		t.Fatal("scan did not report the expected key")
	}

	keyURL := gitIdentityScanKeyPath + "?path=" + url.QueryEscape(path)
	requestGitIdentity(t, peer, "owner", "GET", keyURL, nil, 403)
	requestGitIdentity(t, g, "owner", "GET", keyURL+"&node="+peerID, nil, 403)
	peerRequest := func(w http.ResponseWriter, r *http.Request, from string) {
		var identity mesh.Identity
		identity.Node.StableID = from
		peer.ServePeer(w, r, &mesh.Peer{ID: peerID}, identity)
	}
	// Allowed peers pair on first contact; only one the owner removed stays refused.
	if err := peer.options.Library.Store.RemovePeer("removed-mesh"); err != nil {
		t.Fatal(err)
	}
	for _, tc := range []struct {
		from, account, path string
		want                int
	}{
		{"fake-client", "member@example.com", path, 403},
		{"fake-client", "", path, 403},
		{"removed-mesh", testBrowserEmail, path, 403},
		{"fake-client", testBrowserEmail, outside, 400},
		{"fake-client", testBrowserEmail, filepath.Join(sshDir, "outside"), 400},
	} {
		r := httptest.NewRequest("GET", gitIdentityScanKeyPath+"?path="+url.QueryEscape(tc.path), nil)
		r.Header.Set("X-Agentpack-User", tc.account)
		w := httptest.NewRecorder()
		peerRequest(w, r, tc.from)
		if w.Code != tc.want || strings.Contains(w.Body.String(), "PRIVATE KEY") {
			t.Fatalf("mesh access from %s as %s returned HTTP %d, want %d", tc.from, tc.account, w.Code, tc.want)
		}
	}

	r := httptest.NewRequest("GET", keyURL, nil)
	r.Header.Set("X-Agentpack-User", testBrowserEmail)
	w := httptest.NewRecorder()
	peerRequest(w, r, "fake-client")
	if w.Code != 200 || w.Header().Get("Content-Type") != "application/octet-stream" || !bytes.Equal(w.Body.Bytes(), keyPEM.Bytes()) {
		t.Fatal("mesh transfer changed the legacy key wire format")
	}

	var fetches atomic.Int32
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		fetches.Add(1)
		peerRequest(w, r, "fake-client")
	}))
	t.Cleanup(server.Close)
	target, err := url.Parse(server.URL)
	if err != nil {
		t.Fatal(err)
	}
	g.gitIdentityImportTarget = func(_ context.Context, node string) (*url.URL, error) { return pick(node, peerID, target) }
	importURL := gitIdentitiesAPI + "/import"
	item := func(email, github, node, keyPath string) map[string]any {
		var key any
		if node != "" {
			key = gitIdentityImportKey{node, keyPath}
		}
		return map[string]any{"name": "Machine Owner", "email": email, "github": github, "key": key}
	}
	requestGitIdentity(t, g, "member", "POST", importURL, nil, 403)
	requestGitIdentity(t, g, "owner", "POST", importURL, map[string]any{"items": []any{
		item("untouched@example.com", "", "local", path),
		item("invalid@example.com", "", "local", outside),
	}}, 400)
	if _, err := g.store.DB.ExecContext(t.Context(), `CREATE TRIGGER fail_git_identity_fixture BEFORE INSERT ON git_identities
		WHEN NEW.email = 'fail@example.com' BEGIN SELECT RAISE(ABORT, 'fixture write failure'); END`); err != nil {
		t.Fatal(err)
	}
	requestGitIdentity(t, g, "owner", "POST", importURL, map[string]any{"default": "rollback@example.com", "items": []any{
		item("rollback@example.com", "", "local", path),
		item("fail@example.com", "", "local", path),
	}}, 500)
	if rows, err := g.gitCredentials().GitIdentities(t.Context(), testBrowserEmail); err != nil || len(rows) != 0 {
		t.Fatal("failed batch left a partially imported Git identity", err)
	}
	if id, err := g.store.Credentials().GitIdentityDefault(t.Context(), testBrowserEmail); err != nil || id != "" {
		t.Fatal("failed batch left a default Git identity", err)
	}
	input := map[string]any{"default": "remote@example.com", "items": []any{
		item("literal@example.com", "", "local", path),
		item("stable@example.com", "", localID, path),
		item("remote@example.com", "machine-user", peerID, path),
		item("author@example.com", "", "", ""),
	}}
	requestGitIdentity(t, g, "owner", "POST", importURL, input, 200)
	rows, err := g.gitCredentials().GitIdentities(t.Context(), testBrowserEmail)
	if err != nil || len(rows) != 4 || fetches.Load() != 1 {
		t.Fatalf("machine import rows=%d peer requests=%d error=%v", len(rows), fetches.Load(), err)
	}
	defaultID, err := g.store.Credentials().GitIdentityDefault(t.Context(), testBrowserEmail)
	if err != nil || defaultID == "" {
		t.Fatal("import did not set the default")
	}
	for _, row := range rows {
		if row.Sealed != (prepare != nil) || row.Secret.SSHPrivate.Present() && row.Secret.SSHPublic != public {
			t.Fatal("import changed the expected storage format or SSH public key")
		}
		switch row.Email {
		case "remote@example.com":
			if row.ID != defaultID || row.Label != "@machine-user" || row.Secret.GHToken.Present() || row.Secret.SSHPrivate != private {
				t.Fatal("peer identity or its default was not imported")
			}
		case "stable@example.com", "literal@example.com":
			if row.Label != "example" || row.Secret.SSHPrivate != private {
				t.Fatal("local identity was not imported")
			}
		case "author@example.com":
			if row.Secret.SSHPrivate.Present() {
				t.Fatal("a key was imported without a selection")
			}
		default:
			t.Fatalf("unexpected imported email %s", row.Email)
		}
	}
	requestGitIdentity(t, g, "owner", "POST", importURL, input, 200)
	rows, err = g.gitCredentials().GitIdentities(t.Context(), testBrowserEmail)
	if err != nil || len(rows) != 4 {
		t.Fatal("retrying the import created duplicate identities")
	}
}

func TestGitIdentityLoginExpires(t *testing.T) {
	g := &Gateway{}
	login := &gitHubLogin{
		account: testBrowserEmail,
		attempt: &loginAttempt{step: loginStep{State: "done", ExpiresAt: time.Now().Add(-time.Second)}},
	}
	g.gitHubLogins.Store("expired", login)
	if _, err := g.completedGitHubLogin(testBrowserEmail, "expired"); !errors.Is(err, errGitIdentityInput) {
		t.Fatal("an expired GitHub sign-in can still be attached")
	}
}
