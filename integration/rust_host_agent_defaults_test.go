package integration

import (
	"bufio"
	"context"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"fmt"
	"io"
	"maps"
	"net/http"
	"net/url"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"slices"
	"strings"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/gateway"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state"
	"golang.org/x/crypto/bcrypt"
)

func TestRustAgentDefaultsGoParity(t *testing.T) {
	host := rustHost(t)
	library := os.Getenv("AGENTPACK_RUST_DB")
	if library == "" {
		t.Skip("set AGENTPACK_RUST_DB to the real DB dylib")
	}
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	root := t.TempDir()
	goHome, rustHome := filepath.Join(root, "go"), filepath.Join(root, "rust")
	if err := os.Mkdir(rustHome, 0700); err != nil {
		t.Fatal(err)
	}
	fixture, err := state.Open(goHome)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = fixture.Close() })
	if err := fixture.BindNode(t.Context(), "parity-node"); err != nil {
		t.Fatal(err)
	}
	now := time.Now()
	const password = "parity fixture password"
	passwordHash, err := bcrypt.GenerateFromPassword([]byte(password), bcrypt.MinCost)
	if err != nil {
		t.Fatal(err)
	}
	for _, user := range []struct {
		token              string
		role               string
		disabled           bool
		epoch, cookieEpoch int64
		expiry             time.Time
	}{
		{"owner", "owner", false, 0, 0, now.Add(30 * 24 * time.Hour)},
		{"member", "member", false, 0, 0, now.Add(30 * 24 * time.Hour)},
		{"disabled", "member", true, 0, 0, now.Add(30 * 24 * time.Hour)},
		{"expired", "member", false, 0, 0, now.Add(-time.Hour)},
		{"revoked", "member", false, 5, 0, now.Add(30 * 24 * time.Hour)},
		{"stale", "member", false, 0, 0, now.Add(time.Hour)},
	} {
		email := user.token + "@example.com"
		if _, err := fixture.DB.Exec("INSERT INTO users(email,role,disabled,sessions_valid_after,password_hash,incarnation) VALUES(?,?,?,?,?,?)", email, user.role, user.disabled, user.epoch, string(passwordHash), user.token+"-incarnation"); err != nil {
			t.Fatal(err)
		}
		hash := sha256.Sum256([]byte(user.token))
		if _, err := fixture.DB.Exec("INSERT INTO auth_sessions(token_hash,email,created_at,expires_at,session_epoch) VALUES(?,?,?,?,?)", hash[:], email, now.UnixMilli(), user.expiry.UnixMilli(), user.cookieEpoch); err != nil {
			t.Fatal(err)
		}
	}
	seedSavedSessions(t, fixture, now)
	seedConversations(t, fixture)
	seedArchive(t, fixture, goHome, now)
	if err := fixture.Close(); err != nil {
		t.Fatal(err)
	}
	copyParityFile(t, filepath.Join(goHome, "state.db"), filepath.Join(rustHome, "state.db"), 0600)
	archivePath := filepath.Join(rustHome, "archive.db")
	archiveDigest := sha256.Sum256(copyParityFile(t, filepath.Join(goHome, "archive.db"), archivePath, 0600))
	binary := filepath.Join(root, filepath.Base(host))
	copyParityFile(t, host, binary, 0700)
	libName := map[string]string{"linux": "libap_db.so", "darwin": "libap_db.dylib", "windows": "libap_db.dll"}[runtime.GOOS]
	libPath := filepath.Join(root, "agentpack-libs", "db", "1.2.3", libName)
	if err := os.MkdirAll(filepath.Dir(libPath), 0700); err != nil {
		t.Fatal(err)
	}
	digest := sha256.Sum256(copyParityFile(t, library, libPath, 0700))
	pin := fmt.Sprintf(`{"abi_major":1,"libraries":[{"name":"db","version":"1.2.3","sha256":{"%s/%s":"%x"}}]}`, runtime.GOOS, runtime.GOARCH, digest)
	if err := os.WriteFile(filepath.Join(root, "release-manifest.json"), []byte(pin), 0600); err != nil {
		t.Fatal(err)
	}
	ctx, cancel := context.WithCancel(t.Context())
	done := make(chan error, 1)
	go func() {
		done <- gateway.ServeGateway(ctx, gateway.GatewayOptions{Home: goHome, Address: "127.0.0.1:0", Version: "fixture"})
	}()
	t.Cleanup(func() {
		cancel()
		select {
		case err := <-done:
			if err != nil {
				t.Error(err)
			}
		case <-time.After(5 * time.Second):
			t.Error("Go gateway did not stop")
		}
	})
	if err := gateway.WaitForGateway(ctx, goHome); err != nil {
		t.Fatal(err)
	}
	node, err := network.LoadNode(goHome)
	if err != nil {
		t.Fatal(err)
	}
	command := exec.CommandContext(t.Context(), binary, "serve-browser")
	command.Env = append(os.Environ(), "AGENTPACK_HOME="+rustHome)
	command.Stderr = os.Stderr
	stdout, err := command.StdoutPipe()
	if err != nil {
		t.Fatal(err)
	}
	if err := command.Start(); err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = command.Process.Kill(); _ = command.Wait() })
	address, err := bufio.NewReader(stdout).ReadString('\n')
	if err != nil {
		t.Fatal(err)
	}
	goURL, rustURL := "http://"+node.Address, strings.TrimSpace(address)
	client := &http.Client{Timeout: 4 * time.Second, Transport: &http.Transport{DisableCompression: true}}
	t.Cleanup(client.CloseIdleConnections)
	type request struct{ method, cookie, body, origin, host, etag, path, accept, lastEventID, byteRange string }
	type result struct {
		status                                                                int
		body, etag, cache, contentType, cookie, retry, truncated, archiveMain string
	}
	call := func(base string, input request) result {
		t.Helper()
		if input.path == "" {
			input.path = "/api/agents/defaults"
		}
		r, err := http.NewRequestWithContext(t.Context(), input.method, base+input.path, strings.NewReader(input.body))
		if err != nil {
			t.Fatal(err)
		}
		if input.cookie != "" {
			r.Header.Set("Cookie", input.cookie)
		}
		if input.host != "" {
			r.Host = input.host
		}
		if input.origin == "same" {
			r.Header.Set("Origin", base)
		} else if input.origin != "" {
			r.Header.Set("Origin", input.origin)
		}
		if input.etag != "" {
			r.Header.Set("If-None-Match", input.etag)
		}
		if input.accept != "" {
			r.Header.Set("Accept", input.accept)
		}
		if input.lastEventID != "" {
			r.Header.Set("Last-Event-ID", input.lastEventID)
		}
		if input.byteRange != "" {
			r.Header.Set("Range", input.byteRange)
		}
		// These headers alone must not grant peer or owner authority.
		r.Header.Set("X-Agentpack-Peer", "fake-node")
		r.Header.Set("X-Agentpack-User", "owner@example.com")
		response, err := client.Do(r)
		if err != nil {
			t.Fatal(err)
		}
		defer response.Body.Close()
		data, err := io.ReadAll(response.Body)
		if err != nil {
			t.Fatal(err)
		}
		return result{response.StatusCode, string(data), response.Header.Get("ETag"), response.Header.Get("Cache-Control"), response.Header.Get("Content-Type"), response.Header.Get("Set-Cookie"), response.Header.Get("Retry-After"), response.Header.Get("X-Agentpack-Truncated"), response.Header.Get("X-Agentpack-Archive-Main")}
	}
	compare := func(input request, expected int) result {
		t.Helper()
		goResult, rustResult := call(goURL, input), call(rustURL, input)
		if goResult.status != expected || goResult != rustResult {
			if len(goResult.body) > 1024 || len(rustResult.body) > 1024 {
				goResult.body = fmt.Sprintf("%d bytes: %.160s", len(goResult.body), goResult.body)
				rustResult.body = fmt.Sprintf("%d bytes: %.160s", len(rustResult.body), rustResult.body)
			}
			t.Fatalf("%+v: want %d, Go %+v, Rust %+v", input, expected, goResult, rustResult)
		}
		return rustResult
	}
	for _, token := range []string{"", "missing", "disabled", "expired", "revoked"} {
		compare(request{method: "GET", cookie: "agentpack_session=" + token}, 401)
	}
	compare(request{method: "GET", cookie: "__Host-agentpack_session=owner"}, 401)
	member := "agentpack_session=member"
	owner := "agentpack_session=owner"
	const history = "/api/sessions?history=1"
	compare(request{method: "GET", path: history}, 401)
	compare(request{method: "GET", path: history, cookie: "agentpack_session=revoked"}, 401)
	compare(request{method: "GET", path: history, cookie: owner, host: "rebind.example"}, 403)
	compare(request{method: "GET", path: history, cookie: owner, origin: "https://other.example"}, 403)
	compare(request{method: "GET", path: history + "&limit=0", cookie: owner}, 400)
	compare(request{method: "GET", path: history + "&before=invalid", cookie: owner}, 400)
	list := func(cookie, path string, ids ...string) result {
		t.Helper()
		page := compare(request{method: "GET", path: path, cookie: cookie}, 200)
		var value struct {
			Sessions []session.SessionInfo
			Next     string
		}
		if err := json.Unmarshal([]byte(page.body), &value); err != nil {
			t.Fatal(err)
		}
		var got []string
		for _, row := range value.Sessions {
			got = append(got, row.ID)
		}
		if !slices.Equal(got, ids) {
			t.Fatalf("history %s: got %v, want %v", path, got, ids)
		}
		return page
	}
	list(owner, history, "public", "owner-private", "old-public")
	list(owner, history+"&node=some-peer", "public", "owner-private", "old-public")
	list(member, history, "public", "member-private", "old-public")
	page := list(owner, history+"&limit=1", "public")
	var cursor struct{ Next string }
	if err := json.Unmarshal([]byte(page.body), &cursor); err != nil || cursor.Next == "" {
		t.Fatalf("missing cursor: %s (%v)", page.body, err)
	}
	list(owner, history+"&before="+url.QueryEscape(cursor.Next), "owner-private", "old-public")
	list(owner, history+"&before=0:no-more")
	compare(request{method: "HEAD", path: history + "&limit=1", cookie: owner}, 200)
	compare(request{method: "GET", path: history + "&limit=1", cookie: owner, etag: "W/" + page.etag}, 304)
	for _, id := range []string{"member-private", "same-email-old-incarnation", "private-unbound", "hidden", "missing"} {
		compare(request{method: "GET", path: "/api/sessions/" + id, cookie: owner}, 404)
	}
	for _, id := range []string{"owner-private", "crew-turn", "child", "public", "remote"} {
		compare(request{method: "GET", path: "/api/sessions/" + id, cookie: owner}, 200)
	}
	compare(request{method: "GET", path: "/api/sessions/crew-turn", cookie: member}, 404)
	compare(request{method: "GET", path: "/api/sessions/%70ublic", cookie: member}, 200)
	compare(request{method: "GET", path: "/api/sessions/public?node=other", cookie: owner}, 400)
	compare(request{method: "GET", path: "/api/sessions/remote?node=some-peer", cookie: owner}, 200)
	const conversation = "/api/sessions/conversation-long/conversation"
	compare(request{method: "GET", path: conversation}, 401)
	compare(request{method: "GET", path: conversation, cookie: "agentpack_session=revoked"}, 401)
	compare(request{method: "GET", path: conversation, cookie: member}, 404)
	compare(request{method: "GET", path: conversation, cookie: owner, origin: "https://other.example"}, 403)
	compare(request{method: "GET", path: conversation + "?node=other", cookie: owner}, 400)
	for _, item := range []struct {
		id     string
		status int
	}{
		{"shell", 404}, {"missing", 404}, {"old-public", 503}, {"conversation-corrupt", 500},
	} {
		compare(request{method: "GET", path: "/api/sessions/" + item.id + "/conversation", cookie: owner}, item.status)
	}
	for _, page := range []struct {
		path        string
		first, last int
		truncated   string
	}{
		{conversation, 7, 7, "true"},
		{conversation + "?before=7", 2, 6, "true"},
		{conversation + "?before=2", 1, 1, ""},
		{conversation + "?before=1", 0, 0, ""},
		{conversation + "?since=5&before=7", 6, 6, ""},
		{conversation + "?since=5", 6, 7, "true"},
		{conversation + "?since=-2&before=bad", 7, 7, "true"},
		{conversation + "?since=999999999999999999999", 0, 0, "true"},
		{"/api/sessions/conversation-large/conversation?before=2", 1, 1, ""},
		{"/api/sessions/conversation-large/conversation", 1, 1, ""},
		{"/api/sessions/conversation-raw/conversation", 1, 1, ""},
		{"/api/sessions/conversation-oversize/conversation", 0, 0, "true"},
	} {
		result := compare(request{method: "GET", path: page.path, cookie: owner, etag: "*"}, 200)
		if result.truncated != page.truncated || result.contentType != "application/x-ndjson" || result.etag != "" {
			t.Fatalf("unexpected page headers for %s", page.path)
		}
		decoder := json.NewDecoder(strings.NewReader(result.body))
		for seq := page.first; seq > 0 && seq <= page.last; seq++ {
			var event struct{ Seq int }
			if err := decoder.Decode(&event); err != nil || event.Seq != seq {
				t.Fatalf("page %s: got sequence %d, want %d (%v)", page.path, event.Seq, seq, err)
			}
		}
		var extra any
		if err := decoder.Decode(&extra); err != io.EOF {
			t.Fatalf("page %s: expected EOF, got %v", page.path, err)
		}
	}
	compare(request{method: "HEAD", path: conversation, cookie: owner}, 200)
	const archived = "/api/sessions/conversation-archived/conversation"
	compare(request{method: "GET", path: archived}, 401)
	compare(request{method: "GET", path: archived, cookie: member}, 404)
	compare(request{method: "GET", path: archived, cookie: owner, etag: "*", byteRange: "bytes=0-5"}, 200)
	archivePage := compare(request{method: "GET", path: archived + "?before=3&since=1", cookie: owner}, 200)
	if archivePage.archiveMain != session.LocalHostname() || archivePage.truncated != "" || !strings.HasPrefix(archivePage.body, "{\"seq\":2,") || strings.Count(archivePage.body, "\n") != 1 {
		t.Fatalf("unexpected archive page: %+v", archivePage)
	}
	stream := compare(request{method: "GET", path: archived + "?stream=1", cookie: owner, lastEventID: "2"}, 200)
	if stream.contentType != "text/event-stream" || !strings.HasPrefix(stream.body, "id: 3\ndata: ") || !strings.HasSuffix(stream.body, "event: truncated\n\n") {
		t.Fatalf("unexpected archive stream: %+v", stream)
	}
	compare(request{method: "GET", path: archived + "?before=3", cookie: owner, accept: "text/event-stream"}, 200)
	compare(request{method: "HEAD", path: archived, cookie: owner}, 200)
	archiveBytes, err := os.ReadFile(archivePath)
	if err != nil || sha256.Sum256(archiveBytes) != archiveDigest {
		t.Fatalf("archive bytes changed: %v", err)
	}
	// An unready archive or late local events must not expose older bodies or write archive.db.
	rustStore, err := state.Open(rustHome)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = rustStore.Close() })
	for _, mutation := range []struct{ prepare, restore string }{
		{"UPDATE mesh_settings SET value='other' WHERE key='archive_node'", "UPDATE mesh_settings SET value='parity-node' WHERE key='archive_node'"},
		{"INSERT INTO conversation_events(session_id,seq,body) VALUES('conversation-archived',4,'{}')", "DELETE FROM conversation_events WHERE session_id='conversation-archived'"},
		{`INSERT INTO archive_edits(id,edit) VALUES ('pending','{"session":"conversation-archived"}')`, "DELETE FROM archive_edits WHERE id='pending'"},
	} {
		if _, err := rustStore.DB.Exec(mutation.prepare); err != nil {
			t.Fatal(err)
		}
		if reply := call(rustURL, request{method: "GET", path: archived, cookie: owner}); reply.status != 503 || reply.body != "archive unavailable\n" {
			t.Fatalf("archive should pause: %+v", reply)
		}
		if _, err := rustStore.DB.Exec(mutation.restore); err != nil {
			t.Fatal(err)
		}
	}
	parkedArchive := archivePath + ".fixture"
	if err := os.Rename(archivePath, parkedArchive); err != nil {
		t.Fatal(err)
	}
	if reply := call(rustURL, request{method: "GET", path: archived, cookie: owner}); reply.status != 503 || reply.archiveMain != session.LocalHostname() {
		t.Fatalf("missing archive should pause: %+v", reply)
	}
	if _, err := os.Lstat(archivePath); !os.IsNotExist(err) {
		t.Fatalf("archive read created a file: %v", err)
	}
	if err := os.Rename(parkedArchive, archivePath); err != nil {
		t.Fatal(err)
	}
	compare(request{method: "GET", path: archived, cookie: owner}, 200)

	compare(request{method: "GET", path: "/api/sessions/remote/conversation?node=some-peer", cookie: owner}, 404)
	if got := call(rustURL, request{method: "GET", path: conversation + "?stream=1", cookie: owner}).status; got != 501 {
		t.Fatalf("unsupported stream returned %d", got)
	}

	compare(request{method: "GET", cookie: owner, host: "rebind.example"}, 403)
	compare(request{method: "GET", cookie: owner, origin: "https://other.example"}, 403)
	compare(request{method: "PUT", cookie: owner, body: `{"code_mode":false}`}, 403)
	compare(request{method: "PUT", cookie: member, origin: "same", body: `{"code_mode":false}`}, 403)
	compare(request{method: "PUT", cookie: owner, origin: "same", body: `{"code_mode":false,"bad_key":true}`}, 400)
	compare(request{method: "PUT", cookie: owner, origin: "same", body: `{"code_mode":null}`}, 400)
	compare(request{method: "PUT", cookie: owner, origin: "same", body: `{} {}`}, 400)
	prior := compare(request{method: "GET", cookie: member}, 200)
	compare(request{method: "HEAD", cookie: member}, 200)
	compare(request{method: "GET", cookie: member, etag: "W/" + prior.etag}, 304)
	compare(request{method: "GET", cookie: "agentpack_session=stale"}, 200)
	update := compare(request{method: "PUT", cookie: owner, origin: "same", body: `{"code_mode":false,"agentpack_tools":false}`}, 200)
	var defaults state.AgentDefaults
	if err := json.Unmarshal([]byte(update.body), &defaults); err != nil || defaults.CodeMode || defaults.AgentpackTools || !defaults.RemoteCommands {
		t.Fatalf("unexpected defaults after update: %s (%v)", update.body, err)
	}
	compare(request{method: "GET", cookie: member, etag: prior.etag}, 200)
	for _, home := range []string{goHome, rustHome} {
		store, err := state.Open(home)
		if err != nil {
			t.Fatal(err)
		}
		_, err = store.DB.Exec(`CREATE TRIGGER parity_reject_default BEFORE INSERT ON agent_defaults
			WHEN NEW.key='replace_subagents' BEGIN SELECT RAISE(ABORT,'fixture refusal'); END`)
		closeErr := store.Close()
		if err != nil || closeErr != nil {
			t.Fatalf("install rollback fixture: %v, %v", err, closeErr)
		}
	}
	compare(request{method: "PUT", cookie: owner, origin: "same", body: `{"agentpack_tools":true,"replace_subagents":false}`}, 500)
	for _, home := range []string{goHome, rustHome} {
		store, err := state.OpenReadOnly(home)
		if err != nil {
			t.Fatal(err)
		}
		t.Cleanup(func() { _ = store.Close() })
		got, err := state.ReadAgentDefaults(t.Context(), store)
		if err != nil || got != defaults {
			t.Fatalf("stored defaults in %s: %+v, %v", home, got, err)
		}
		var batches, expires int64
		if err := store.QueryRow("SELECT count(DISTINCT batch) FROM sync_log WHERE \"table\"='agent_defaults'").Scan(&batches); err != nil || batches != 1 {
			t.Fatalf("write did not produce one replicated batch in %s: %d %v", home, batches, err)
		}
		hash := sha256.Sum256([]byte("stale"))
		if err := store.QueryRow("SELECT expires_at FROM auth_sessions WHERE token_hash=?", hash[:]).Scan(&expires); err != nil || expires < now.Add(29*24*time.Hour).UnixMilli() {
			t.Fatalf("stale login was not extended in %s: %d %v", home, expires, err)
		}
	}

	status := func(cookie string) {
		t.Helper()
		req := request{method: "GET", path: "/api/status", cookie: cookie}
		g, r := call(goURL, req), call(rustURL, req)
		var goStatus, rustStatus map[string]any
		if g.status != 200 || r.status != 200 || json.Unmarshal([]byte(g.body), &goStatus) != nil || json.Unmarshal([]byte(r.body), &rustStatus) != nil || !maps.Equal(goStatus, rustStatus) {
			t.Fatalf("status mismatch: Go %+v, Rust %+v", g, r)
		}
	}
	status("")
	status(owner)
	login := request{method: "POST", path: "/api/login", origin: "same", body: fmt.Sprintf(`{"email":"wrong@example.com","EMAIL":" OWNER@example.com ","email":null,"password":%q}`, password)}
	untrusted := login
	untrusted.origin = "https://untrusted.example"
	compare(untrusted, 403)
	invalid := login
	invalid.body = "{"
	compare(invalid, 400)
	disabled := login
	disabled.body = strings.Replace(login.body, " OWNER@example.com ", "disabled@example.com", 1)
	compare(disabled, 401)
	first := map[string]string{}
	second := map[string]string{}
	for _, base := range []string{goURL, rustURL} {
		for _, tokens := range []map[string]string{first, second} {
			response := call(base, login)
			headers := http.Header{"Set-Cookie": {response.cookie}}
			cookies := (&http.Response{Header: headers}).Cookies()
			if response.status != 200 || response.body != "{\"authenticated\":true,\"email\":\"owner@example.com\"}\n" || len(cookies) != 1 {
				t.Fatalf("login at %s: %d %q", base, response.status, response.body)
			}
			cookie := cookies[0]
			token, err := hex.DecodeString(cookie.Value)
			if cookie.Name != "agentpack_session" || cookie.Path != "/" || !cookie.HttpOnly || cookie.Secure || cookie.SameSite != http.SameSiteStrictMode || err != nil || len(token) != 32 || time.Until(cookie.Expires) < 29*24*time.Hour {
				t.Fatalf("invalid login cookie attributes at %s", base)
			}
			tokens[base] = cookie.Name + "=" + cookie.Value
		}
		if first[base] == second[base] {
			t.Fatalf("login tokens were reused at %s", base)
		}
	}
	checkTokens := func(tokens map[string]string, expected int) {
		t.Helper()
		for base, cookie := range tokens {
			if got := call(base, request{method: "GET", cookie: cookie}).status; got != expected {
				t.Fatalf("protected route at %s: got %d, want %d", base, got, expected)
			}
		}
	}
	checkTokens(first, 200)
	checkTokens(second, 200)
	for base, cookie := range first {
		result := call(base, request{method: "POST", path: "/api/logout", origin: "same", cookie: cookie})
		if result.status != 204 || result.cookie != "agentpack_session=; Path=/; Max-Age=0; HttpOnly; SameSite=Strict" {
			t.Fatalf("logout at %s: %+v", base, result)
		}
	}
	checkTokens(first, 401)
	checkTokens(second, 200)
	compare(request{method: "POST", path: "/api/logout-all", origin: "same", cookie: owner}, 204)
	checkTokens(second, 401)
	compare(request{method: "GET", cookie: owner}, 401)
	compare(request{method: "GET", cookie: member}, 200)
	status(owner)
	for _, home := range []string{goHome, rustHome} {
		store, err := state.OpenReadOnly(home)
		if err != nil {
			t.Fatal(err)
		}
		var epoch int64
		err = store.QueryRow("SELECT sessions_valid_after FROM users WHERE email='owner@example.com'").Scan(&epoch)
		closeErr := store.Close()
		if err != nil || closeErr != nil || epoch <= now.UnixMilli() {
			t.Fatalf("revocation at %s: %d, %v, %v", home, epoch, err, closeErr)
		}
	}
	for range 4 {
		compare(disabled, 401)
	}
	if got := compare(disabled, 429).retry; got != "1" {
		t.Fatalf("expected one second backoff, got %q", got)
	}
}

func seedSavedSessions(t *testing.T, store *state.Store, now time.Time) {
	t.Helper()
	owner := &session.Actor{Kind: "browser", User: "owner@example.com", Incarnation: "owner-incarnation"}
	member := &session.Actor{Kind: "peer", Account: true, User: "member@example.com", Incarnation: "member-incarnation", StableNodeID: "private-tailnet-id"}
	old := &session.Actor{Kind: "browser", User: "owner@example.com", Incarnation: "previous-incarnation"}
	for _, spec := range []struct {
		id       string
		position int
		actor    *session.Actor
		private  bool
	}{
		{"public", 3, owner, false}, {"owner-private", 3, owner, true}, {"member-private", 2, member, true}, {"old-public", 1, nil, false},
		{"hidden", 6, owner, false}, {"crew-turn", 7, owner, false}, {"child", 8, owner, false}, {"shell", 9, owner, false},
		{"same-email-old-incarnation", 10, old, true}, {"private-unbound", 11, nil, true}, {"remote", 0, nil, false},
	} {
		info := session.SessionInfo{ID: spec.id, Directory: "/fixture", Harness: "codex", Mode: "dev", Transport: "acp", LastUsed: now.Add(time.Duration(spec.position) * time.Nanosecond), StartedAt: now.Add(-time.Hour), StartedBy: spec.actor, AccountPrivate: spec.private, Title: "Example <&>", State: session.TerminalState{Interactive: true, Running: true, Restarting: true, Columns: 80, Rows: 24}, AgentCapabilities: &session.AgentCapabilities{LoadSession: true, PromptCapabilities: &session.AgentPromptCapabilities{Image: true}}, CodeMode: true}
		switch spec.id {
		case "crew-turn":
			info.CrewLink = &session.CrewLink{TurnChat: true, ThreadID: "thread", AgentID: "agent"}
		case "child":
			info.ParentID = "public"
		case "shell":
			info.Transport = "shell"
		}
		if err := session.UpsertSession(t.Context(), store.DB, info); err != nil {
			t.Fatal(err)
		}
	}
	for _, statement := range []string{
		"UPDATE sessions SET hidden=1 WHERE id='hidden'",
		"UPDATE sessions SET transport='shell',node_id='some-peer' WHERE id='remote'",
		"UPDATE sessions SET ended_at=last_used,archived_at=last_used,git_identity='' WHERE id='old-public'",
		`UPDATE sessions SET goal='{"objective":"fixture","state":"paused","limits":{"minutes":1.5}}', waiting='[{"kind":"task","peer":"fixture","ignored":"private"}]', subagents='[{"id":"sub","state":"idle","started_at":42}]' WHERE id='public'`,
	} {
		if _, err := store.DB.Exec(statement); err != nil {
			t.Fatal(err)
		}
	}
}

func seedConversations(t *testing.T, store *state.Store) {
	t.Helper()
	owner := &session.Actor{Kind: "browser", User: "owner@example.com", Incarnation: "owner-incarnation"}
	for _, fixture := range []struct {
		id          string
		count, size int
		truncated   bool
	}{
		{"conversation-long", 7, 200 << 10, true}, {"conversation-large", 1, 2 << 20, false},
		{"conversation-corrupt", 1, 0, false}, {"conversation-raw", 1, 0, false},
		{"conversation-oversize", 1, 4 << 20, false},
	} {
		info := session.SessionInfo{ID: fixture.id, ParentID: "public", Transport: "acp", StartedBy: owner, AccountPrivate: true}
		if err := session.UpsertSession(t.Context(), store.DB, info); err != nil {
			t.Fatal(err)
		}
		if _, err := store.DB.Exec("UPDATE sessions SET last_seq=?,conversation_truncated=? WHERE id=?", fixture.count, fixture.truncated, fixture.id); err != nil {
			t.Fatal(err)
		}
		text := strings.Repeat("q", fixture.size)
		for i := 1; i <= fixture.count; i++ {
			body := fmt.Sprintf(`{"seq":%d,"ts":27,"kind":"agent_message_chunk","payload":{"text":%q}}`, i, text)
			switch fixture.id {
			case "conversation-corrupt":
				body = `{"seq":99,"kind":"prompt"}`
			case "conversation-raw":
				body = `{"seq":1,"kind":"prompt","payload": { "z": "text <&>", "a": 1.0, "nested": [ 1, 2 ] },"private":true}`
			}
			if _, err := store.DB.Exec("INSERT INTO conversation_events(session_id,seq,body) VALUES(?,?,?)", fixture.id, i, body); err != nil {
				t.Fatal(err)
			}
		}
	}
}

func seedArchive(t *testing.T, store *state.Store, home string, now time.Time) {
	t.Helper()
	owner := &session.Actor{Kind: "browser", User: "owner@example.com", Incarnation: "owner-incarnation"}
	info := session.SessionInfo{ID: "conversation-archived", ParentID: "public", Transport: "acp", StartedBy: owner, AccountPrivate: true}
	if err := session.UpsertSession(t.Context(), store.DB, info); err != nil {
		t.Fatal(err)
	}
	if _, err := store.DB.Exec("UPDATE sessions SET last_seq=3,conversation_truncated=1,ended_at=?,archived_at=? WHERE id=?", now.UnixNano(), now.UnixNano(), info.ID); err != nil {
		t.Fatal(err)
	}
	if _, err := store.DB.Exec("INSERT INTO mesh_settings(key,value) VALUES ('main_node','parity-node'),('archive_node','parity-node') ON CONFLICT(key) DO UPDATE SET value=excluded.value"); err != nil {
		t.Fatal(err)
	}
	if _, err := store.DB.Exec("INSERT INTO mesh_nodes(node_id,name) VALUES ('parity-node',?)", session.LocalHostname()); err != nil {
		t.Fatal(err)
	}
	archive, err := state.OpenArchive(home)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = archive.Close() })
	for seq := 1; seq <= 3; seq++ {
		body := fmt.Sprintf(`{"seq":%d,"ts":27,"kind":"agent_message_chunk","payload":{"text":"archive <&>"}}`, seq)
		if _, err := archive.Exec("INSERT INTO conversation_events(session_id,seq,body) VALUES(?,?,?)", info.ID, seq, body); err != nil {
			t.Fatal(err)
		}
	}
	if err := archive.Close(); err != nil {
		t.Fatal(err)
	}
}
