package integration

import (
	"bufio"
	"bytes"
	"compress/gzip"
	"context"
	"crypto/sha256"
	"database/sql"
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
	"strconv"
	"strings"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/gateway"
	"github.com/olegpustovit/agentpack/internal/gateway/mesh"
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
	recording := goParityFixtureDir(t) != ""
	group := "history"
	observations := make(map[string][]goParityHTTP)
	var seed, defaultsSeed []string
	eventSeed := make(map[string][]string)
	tokens := make(map[string]string)
	if recording {
		for table, fields := range map[string]string{
			"users":         "email,role,disabled,sessions_valid_after,password_hash,incarnation",
			"auth_sessions": "token_hash,email,created_at,expires_at,session_epoch",
			"sessions":      "id,node_id,name,directory,folder_id,harness,mode,transport,last_used,started_at,ended_at,archived_at,started_by,account_private,title,state,agent_capabilities,code_mode,crew_link,parent_id,hidden,git_identity,goal,waiting,subagents,last_seq,conversation_truncated",
			"mesh_settings": "key,value",
		} {
			seed = append(seed, goParitySeedRows(t, fixture.DB, table, fields)...)
		}
		for _, row := range goParitySeedRows(t, fixture.DB, "conversation_events", "session_id,seq,body") {
			_, values, ok := strings.Cut(row, "VALUES ('")
			if !ok {
				t.Fatal("bad fixture event row")
			}
			id, _, _ := strings.Cut(values, "'")
			eventSeed[id] = append(eventSeed[id], row)
		}
		archive, err := os.ReadFile(filepath.Join(goHome, "archive.db"))
		if err != nil {
			t.Fatal(err)
		}
		t.Cleanup(func() {
			if t.Failed() {
				return
			}
			var compressed bytes.Buffer
			writer := gzip.NewWriter(&compressed)
			if err := json.NewEncoder(writer).Encode(map[string]any{"archive": archive, "events": eventSeed}); err != nil {
				t.Fatal(err)
			}
			if err := writer.Close(); err != nil {
				t.Fatal(err)
			}
			recordGoParity(t, "defaults.json", map[string]any{"sql": seed, "login_defaults": defaultsSeed, "archive_and_events": compressed.Bytes(), "http": observations})
		})
	}
	if err := fixture.Close(); err != nil {
		t.Fatal(err)
	}
	copyParityFile(t, filepath.Join(goHome, "state.db"), filepath.Join(rustHome, "state.db"), 0600)
	archivePath := filepath.Join(rustHome, "archive.db")
	archiveDigest := sha256.Sum256(copyParityFile(t, filepath.Join(goHome, "archive.db"), archivePath, 0600))
	goURL, rustURL := startBrowserParity(t, root, goHome, rustHome, host, library)
	client := &http.Client{Timeout: 4 * time.Second, Transport: &http.Transport{DisableCompression: true}}
	t.Cleanup(client.CloseIdleConnections)
	type request struct{ method, cookie, body, origin, host, etag, path, accept, lastEventID, byteRange string }
	type result struct {
		status                                                                int
		body, etag, cache, contentType, cookie, retry, truncated, archiveMain string
	}
	capture := func(input request, result result) {
		t.Helper()
		headers := make(map[string]string)
		for field, value := range map[string]string{"Cookie": input.cookie, "Origin": input.origin, "Host": input.host, "If-None-Match": input.etag, "Accept": input.accept, "Last-Event-ID": input.lastEventID, "Range": input.byteRange} {
			if value != "" {
				headers[field] = value
			}
		}
		if input.origin == "same" {
			headers["Origin"] = "$ORIGIN"
		}
		if alias, ok := tokens[input.cookie]; ok {
			headers["Cookie"] = alias
		}
		cookie := result.cookie
		if input.path == "/api/login" && result.status == 200 {
			value := strings.SplitN(cookie, ";", 2)[0]
			alias := fmt.Sprintf("$COOKIE%d", len(tokens)+1)
			tokens[value] = alias
			parts := strings.Split(cookie, "; ")
			parts[0] = alias
			for i, part := range parts {
				if strings.HasPrefix(part, "Expires=") {
					parts[i] = "Expires=$EXPIRES"
				}
			}
			cookie = strings.Join(parts, "; ")
		}
		archiveMain := result.archiveMain
		if archiveMain == session.LocalHostname() {
			archiveMain = "$HOSTNAME"
		}
		body := result.body
		if input.path == "/api/status" {
			body = strings.ReplaceAll(body, session.LocalHostname(), "$HOSTNAME")
		}
		if len(body) > 65536 {
			body = fmt.Sprintf("$SHA256:%x:%d", sha256.Sum256([]byte(body)), len(body))
		}
		observations[group] = append(observations[group], goParityHTTP{Method: input.method, Path: input.path, Request: headers, Input: input.body, Status: result.status,
			Headers: []string{result.contentType, result.etag, result.cache, cookie, result.retry, result.truncated, archiveMain}, Body: []string{body}})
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
		got := result{response.StatusCode, string(data), response.Header.Get("ETag"), response.Header.Get("Cache-Control"), response.Header.Get("Content-Type"), response.Header.Get("Set-Cookie"), response.Header.Get("Retry-After"), response.Header.Get("X-Agentpack-Truncated"), response.Header.Get("X-Agentpack-Archive-Main")}
		if recording && base == goURL {
			capture(input, got)
		}
		return got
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
	compare(request{method: "GET", path: "/api/sessions", cookie: owner}, 200)
	compare(request{method: "GET", path: "/api/sessions?node=some-peer", cookie: member}, 502)
	compare(request{method: "GET", path: "/api/sessions?directory=/fixture", cookie: owner}, 200)
	if empty := compare(request{method: "GET", path: "/api/sessions?directory=/missing", cookie: owner}, 200); empty.body != "[]\n" {
		t.Fatalf("directory with no sessions: %s", empty.body)
	}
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
	group = "lookup"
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
	group = "paging"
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
		if strings.Contains(page.path, "conversation-large") {
			group = "large"
		}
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
	group = "paging"
	compare(request{method: "HEAD", path: conversation, cookie: owner}, 200)
	group = "archive"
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

	group = "paging"
	compare(request{method: "GET", path: "/api/sessions/remote/conversation?node=some-peer", cookie: owner}, 404)
	// A chat without a worker streams its stored log the same way from both gateways.
	compare(request{method: "GET", path: conversation + "?stream=1", cookie: owner}, 200)

	group = "preferences"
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

	group = "login"
	if recording {
		store, err := state.OpenReadOnly(goHome)
		if err != nil {
			t.Fatal(err)
		}
		defer store.Close()
		rows, err := store.Query("SELECT quote(key),quote(value) FROM agent_defaults ORDER BY key")
		if err != nil {
			t.Fatal(err)
		}
		defer rows.Close()
		for rows.Next() {
			var key, value string
			if err := rows.Scan(&key, &value); err != nil {
				t.Fatal(err)
			}
			defaultsSeed = append(defaultsSeed, "INSERT INTO agent_defaults(key,value) VALUES ("+key+","+value+")")
		}
		if err := rows.Err(); err != nil {
			t.Fatal(err)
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

func TestRustBrowserClaimGoParity(t *testing.T) {
	host := rustHost(t)
	library := os.Getenv("AGENTPACK_RUST_DB")
	if library == "" {
		t.Skip("set AGENTPACK_RUST_DB to the real DB dylib")
	}
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	const password = "fresh fixture password"
	const legacyPassword = "legacy fixture password"
	const email = "owner@example.com"
	const claim = `{"email":"  Owner@Example.COM  ","password":"fresh fixture password","current_password":"legacy fixture password"}`
	const wrong = `{"email":"owner@example.com","password":"fresh fixture password","current_password":"wrong"}`
	for _, scenario := range []string{"fresh", "legacy", "joining", "limited"} {
		t.Run(scenario, func(t *testing.T) {
			root := t.TempDir()
			goHome, rustHome := filepath.Join(root, "go"), filepath.Join(root, "rust")
			store, err := state.Open(goHome)
			if err != nil {
				t.Fatal(err)
			}
			t.Cleanup(func() { _ = store.Close() })
			if err := store.BindNode(t.Context(), "parity-node"); err != nil {
				t.Fatal(err)
			}
			epoch := time.Now().Add(time.Hour).UnixMilli()
			if _, err := store.DB.Exec("INSERT INTO mesh_settings(key,value) VALUES('account_epoch',?)", epoch); err != nil {
				t.Fatal(err)
			}
			if scenario == "joining" {
				if _, err := store.DB.Exec("UPDATE local_node SET join_peer='fixture-peer' WHERE id=1"); err != nil {
					t.Fatal(err)
				}
			}
			if err := store.Close(); err != nil {
				t.Fatal(err)
			}
			if err := os.Mkdir(rustHome, 0700); err != nil {
				t.Fatal(err)
			}
			copyParityFile(t, filepath.Join(goHome, "state.db"), filepath.Join(rustHome, "state.db"), 0600)
			legacy := scenario == "legacy" || scenario == "limited"
			var originalHash []byte
			if legacy {
				originalHash, err = bcrypt.GenerateFromPassword([]byte(legacyPassword), bcrypt.MinCost)
				if err != nil {
					t.Fatal(err)
				}
				for _, home := range []string{goHome, rustHome} {
					dir := filepath.Join(home, "network")
					if err := os.MkdirAll(dir, 0700); err != nil {
						t.Fatal(err)
					}
					for name, data := range map[string][]byte{"root-password": originalHash, "setup-token": []byte("obsolete fixture token")} {
						if err := os.WriteFile(filepath.Join(dir, name), data, 0600); err != nil {
							t.Fatal(err)
						}
					}
				}
			}
			goURL, rustURL := startBrowserParity(t, root, goHome, rustHome, host, library)
			client := &http.Client{Timeout: 4 * time.Second}
			t.Cleanup(client.CloseIdleConnections)
			type result struct {
				status      int
				body, cache string
				retry       bool
				cookies     []*http.Cookie
				err         error
			}
			call := func(base, path, body string, headers map[string]string, cookie *http.Cookie) result {
				method := http.MethodGet
				if body != "" {
					method = http.MethodPost
				}
				r, err := http.NewRequestWithContext(t.Context(), method, base+path, strings.NewReader(body))
				if err != nil {
					return result{err: err}
				}
				for name, value := range headers {
					if name == "Host" {
						r.Host = value
						continue
					}
					if value == "same" {
						value = base
					}
					r.Header.Set(name, value)
				}
				if cookie != nil {
					r.AddCookie(cookie)
				}
				response, err := client.Do(r)
				if err != nil {
					return result{err: err}
				}
				defer response.Body.Close()
				data, err := io.ReadAll(response.Body)
				return result{response.StatusCode, string(data), response.Header.Get("Cache-Control"), response.Header.Get("Retry-After") != "", response.Cookies(), err}
			}
			sameOrigin := map[string]string{"Origin": "same"}
			var observations []goParityHTTP
			var success map[string]any
			record := func(path, body string, headers map[string]string, got result) goParityHTTP {
				method := http.MethodGet
				if body != "" {
					method = http.MethodPost
				}
				request := maps.Clone(headers)
				if request["Origin"] == "same" {
					request["Origin"] = "$ORIGIN"
				}
				return goParityHTTP{Method: method, Path: path, Request: request, Input: body,
					Status: got.status, Body: []string{got.body}, Headers: []string{got.cache, strconv.FormatBool(got.retry)}}
			}
			t.Cleanup(func() {
				if !t.Failed() {
					recordGoParity(t, "claim.json", map[string]any{"steps": observations, "success": success,
						"legacy": legacy, "joining": scenario == "joining", "legacy_password": legacyPassword,
						"epoch_increase_ms": time.Hour.Milliseconds()})
				}
			})
			compare := func(path, body string, headers map[string]string, status int, message string) {
				t.Helper()
				for _, base := range []string{goURL, rustURL} {
					got := call(base, path, body, headers, nil)
					if got.err != nil || got.status != status || got.body != message+"\n" || got.cache != "no-store" || len(got.cookies) != 0 || got.retry != (status == http.StatusTooManyRequests) {
						t.Fatalf("%s %s: wanted %d %q, got %d %q (cache %q, retry %t, %v)", base, path, status, message, got.status, got.body, got.cache, got.retry, got.err)
					}
					if base == goURL && os.Getenv("AGENTPACK_RECORD_PARITY") != "" {
						observations = append(observations, record(path, body, headers, got))
					}
				}
			}
			const path = "/api/claim"
			if scenario != "joining" {
				compare(path, "", nil, 403, "unclaimed")
			}
			compare(path, claim, nil, 403, "origin required")
			compare(path, claim, map[string]string{"Origin": "https://elsewhere.example"}, 403, "cross-origin access refused")
			compare(path, claim, map[string]string{"Origin": "same", "Host": "rebind.example"}, 403, "unrecognized gateway host")
			compare(path, claim, map[string]string{"Origin": "same", "X-Forwarded-Host": "proxy.example"}, 403, "unrecognized gateway host")
			if scenario == "joining" {
				compare(path, claim, sameOrigin, 409, "gateway already claimed")
				return
			}
			compare(path, `{"email":""}`, sameOrigin, 400, "email must contain 1 to 254 bytes")
			compare(path, `{"email":"Name <owner@example.com>"}`, sameOrigin, 400, "enter an email address without a display name")
			compare(path, claim+` {}`, sameOrigin, 400, "expected one JSON object")
			if scenario == "limited" {
				for range 5 {
					compare(path, wrong, sameOrigin, 401, "invalid current password")
				}
				compare(path, claim, sameOrigin, 429, "too many attempts; retry later")
				return
			}
			activePassword := password
			if legacy {
				compare(path, wrong, sameOrigin, 401, "invalid current password")
				activePassword = legacyPassword
			} else {
				compare(path, `{"email":"owner@example.com","password":"short"}`, sameOrigin, 400, "password must contain 12 to 72 bytes")
			}
			for base, home := range map[string]string{goURL: goHome, rustURL: rustHome} {
				requests := make(chan result, 2)
				second := base
				if base == rustURL {
					second = startRustBrowser(t, filepath.Join(root, filepath.Base(host)), rustHome)
				}
				for _, endpoint := range []string{base, second} {
					go func() { requests <- call(endpoint, path, claim, sameOrigin, nil) }()
				}
				winner, loser := <-requests, <-requests
				if loser.status == 200 {
					winner, loser = loser, winner
				}
				if winner.err != nil || winner.status != 200 || winner.body != `{"authenticated":true,"email":"owner@example.com"}`+"\n" || winner.cache != "no-store" || len(winner.cookies) != 1 || loser.err != nil || loser.status != 409 || len(loser.cookies) != 0 {
					t.Fatalf("%s concurrent claim: winner %d %q (%v), loser %d %q (%v)", base, winner.status, winner.body, winner.err, loser.status, loser.body, loser.err)
				}
				cookie := winner.cookies[0]
				if cookie.Name != "agentpack_session" || cookie.Value == "" || cookie.Path != "/" || !cookie.HttpOnly || cookie.Secure || cookie.SameSite != http.SameSiteStrictMode || time.Until(cookie.Expires) < 29*24*time.Hour {
					t.Fatal("claim issued an invalid browser cookie")
				}
				defaults := call(base, "/api/agents/defaults", "", nil, cookie)
				if defaults.status != 200 || defaults.err != nil {
					t.Fatalf("claim cookie cannot authenticate: %d %v", defaults.status, defaults.err)
				}
				db, err := state.OpenReadOnly(home)
				if err != nil {
					t.Fatal(err)
				}
				t.Cleanup(func() { _ = db.Close() })
				var hash, role, incarnation string
				var savedEpoch int64
				if err := db.QueryRow("SELECT password_hash,role,incarnation,sessions_valid_after FROM users WHERE email=?", email).Scan(&hash, &role, &incarnation, &savedEpoch); err != nil {
					t.Fatal(err)
				}
				if role != "owner" || len(incarnation) != 32 || savedEpoch != epoch || bcrypt.CompareHashAndPassword([]byte(hash), []byte(activePassword)) != nil || (legacy && hash != string(originalHash)) {
					t.Fatal("persisted owner, account epoch or password did not match")
				}
				var captures int
				if err := db.QueryRow(`SELECT count(*) FROM sync_log WHERE "table"='users' AND "column"='password_hash' AND op='insert' AND value=?`, hash).Scan(&captures); err != nil || captures != 1 {
					t.Fatalf("owner replication capture count %d (%v)", captures, err)
				}
				for _, name := range []string{"root-password", "setup-token"} {
					if _, err := os.Stat(filepath.Join(home, "network", name)); !os.IsNotExist(err) {
						t.Fatalf("legacy file %s survived claim: %v", name, err)
					}
				}
				loginBody := fmt.Sprintf(`{"email":%q,"password":%q}`, email, activePassword)
				login := call(base, "/api/login", loginBody, sameOrigin, nil)
				if login.err != nil || login.status != 200 || len(login.cookies) != 1 {
					t.Fatalf("new owner cannot log in: %d %v", login.status, login.err)
				}
				if base == goURL && os.Getenv("AGENTPACK_RECORD_PARITY") != "" {
					success = map[string]any{
						"winner": record(path, claim, sameOrigin, winner), "loser": record(path, claim, sameOrigin, loser),
						"defaults": record("/api/agents/defaults", "", map[string]string{"Cookie": "agentpack_session=$CLAIM_COOKIE"}, defaults),
						"login":    record("/api/login", loginBody, sameOrigin, login),
						"owner":    map[string]any{"role": role, "incarnation_length": len(incarnation), "captures": captures},
					}
				}
			}
		})
	}
}

const browserAssetsGoFixture = "AGENTPACK_TEST_GO_BROWSER_HOME"

func TestRustBrowserStartupGoParity(t *testing.T) {
	if home := os.Getenv(browserAssetsGoFixture); home != "" {
		if err := gateway.ServeGateway(t.Context(), gateway.GatewayOptions{Home: home, Address: "127.0.0.1:0", Version: "fixture", Assets: gateway.WebAssets()}); err != nil {
			t.Fatal(err)
		}
		return
	}
	host := rustHost(t)
	library := os.Getenv("AGENTPACK_RUST_DB")
	if library == "" {
		t.Skip("set AGENTPACK_RUST_DB to the real DB dylib")
	}
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	root := t.TempDir()
	goHome, rustHome := filepath.Join(root, "go"), filepath.Join(root, "rust")
	store, err := state.Open(goHome)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = store.Close() })
	if err := store.BindNode(t.Context(), "parity-node"); err != nil {
		t.Fatal(err)
	}
	if err := store.Close(); err != nil {
		t.Fatal(err)
	}
	if err := os.Mkdir(rustHome, 0700); err != nil {
		t.Fatal(err)
	}
	copyParityFile(t, filepath.Join(goHome, "state.db"), filepath.Join(rustHome, "state.db"), 0600)
	build := t.TempDir()
	const page = `<!doctype html><script type="module" src="/assets/index-bootstrap.js"></script>`
	const claim = `{"email":"owner@example.com","password":"fixture-password"}`
	var observations []goParityHTTP
	var configBuild string
	var schemaDigest string
	t.Cleanup(func() {
		if !t.Failed() {
			recordGoParity(t, "startup.json", map[string]any{"page": page, "claim": claim, "http": observations,
				"config_build": configBuild, "schema_sha256": schemaDigest, "schema_version": state.SchemaVersion()})
		}
	})
	if err := os.WriteFile(filepath.Join(build, "index.html"), []byte(page), 0600); err != nil {
		t.Fatal(err)
	}
	t.Setenv("AGENTPACK_UI", build)
	goURL, rustURL := startBrowserParity(t, root, goHome, rustHome, host, library)
	client := &http.Client{Timeout: 4 * time.Second, Transport: &http.Transport{DisableCompression: true}}
	t.Cleanup(client.CloseIdleConnections)
	for _, path := range []string{"/", "/login", "/healthz", "/api/config"} {
		want := requestAsset(t, client, goURL, http.MethodGet, path, nil)
		got := requestAsset(t, client, rustURL, http.MethodGet, path, nil)
		status := 200
		if path == "/api/config" {
			status = 403
		}
		if want.status != status || got.status != status || !slices.Equal(want.body, got.body) || !slices.Equal(want.headers, got.headers) {
			t.Errorf("%s: Go %+v, Rust %+v", path, want, got)
		}
		observations = append(observations, goParityHTTP{Method: "GET", Path: path, Status: want.status, Body: want.body, Headers: want.headers})
	}
	for _, base := range []string{goURL, rustURL} {
		request, err := http.NewRequestWithContext(t.Context(), http.MethodPost, base+"/api/claim", strings.NewReader(claim))
		if err != nil {
			t.Fatal(err)
		}
		request.Header.Set("Origin", base)
		response, err := client.Do(request)
		if err != nil {
			t.Fatal(err)
		}
		_ = response.Body.Close()
		if response.StatusCode != 200 {
			t.Fatalf("%s claim returned %d", base, response.StatusCode)
		}
		got := requestAsset(t, client, base, http.MethodGet, "/api/config", nil)
		var config map[string]any
		if err := json.Unmarshal([]byte(got.body[0]), &config); got.status != 200 || err != nil || config["ui_build_id"] != "bootstrap" {
			t.Fatalf("%s config did not describe the selected UI build: %+v (%v)", base, got, err)
		}
		if base == goURL {
			configBuild, _ = config["ui_build_id"].(string)
		}
	}
	if got := requestAsset(t, client, rustURL, http.MethodGet, "/api/unknown", nil); got.status != http.StatusUnauthorized {
		t.Errorf("anonymous API fallback bypassed login: %+v", got)
	}
	// The MCP and OAuth server answers these paths (TestRustMCPGoParity); never the UI.
	for _, path := range []string{"/mcp", "/.well-known/oauth-protected-resource", "/oauth/authorize", "/.well-known/oauth-unknown"} {
		if got := requestAsset(t, client, rustURL, http.MethodGet, path, nil); slices.Contains(got.headers, "text/html") || got.status == 200 && path != "/.well-known/oauth-protected-resource" {
			t.Errorf("%s served static fallback: %+v", path, got)
		}
	}
	probe, err := http.NewRequestWithContext(t.Context(), http.MethodGet, rustURL+"/", nil)
	if err != nil {
		t.Fatal(err)
	}
	probe.Host = "rebind.example"
	response, err := client.Do(probe)
	if err != nil {
		t.Fatal(err)
	}
	_ = response.Body.Close()
	if response.StatusCode != 403 {
		t.Fatalf("browser UI accepted an unrecognized Host: %d", response.StatusCode)
	}

	binary := filepath.Join(root, filepath.Base(host))
	run := func(home string, args ...string) ([]byte, error) {
		ctx, cancel := context.WithTimeout(t.Context(), 5*time.Second)
		defer cancel()
		command := exec.CommandContext(ctx, binary, args...)
		command.Env = append(os.Environ(), "AGENTPACK_HOME="+home)
		return command.CombinedOutput()
	}
	before, err := run(rustHome, "state", "inspect")
	if err != nil {
		t.Fatalf("inspect existing state: %v %s", err, before)
	}
	if out, err := run(rustHome, "state", "init"); err != nil {
		t.Fatalf("initialize current state: %v %s", err, out)
	}
	if after, err := run(rustHome, "state", "inspect"); err != nil || string(after) != string(before) {
		t.Fatalf("reopen changed state identity: %v %s -> %s", err, before, after)
	}

	// state init upgrades a prior schema the way Go's state.Open does (since c6926c1b) and refuses
	// one it does not know, leaving that file untouched. The prior schema is a real one: the
	// current schema without the newest migration's objects.
	schema := func(home string) string {
		t.Helper()
		// Read the file as it is; state.Open would finish an incomplete upgrade itself.
		db, err := sql.Open("sqlite3", "file:"+filepath.Join(home, "state.db")+"?mode=ro")
		if err != nil {
			t.Fatal(err)
		}
		defer db.Close()
		var got string
		if err := db.QueryRow("SELECT json_group_array(json_array(type,name,tbl_name,sql)) FROM (SELECT * FROM sqlite_schema ORDER BY type,name)").Scan(&got); err != nil {
			t.Fatal(err)
		}
		return got
	}
	prior := func(name string, version int, statements ...string) string {
		t.Helper()
		home := filepath.Join(root, name)
		store, err := state.Open(home)
		if err != nil {
			t.Fatal(err)
		}
		for _, statement := range append(statements, fmt.Sprintf("UPDATE schema_meta SET version=%d", version)) {
			if _, err := store.DB.Exec(statement); err != nil {
				t.Fatal(err)
			}
		}
		if err := store.Close(); err != nil {
			t.Fatal(err)
		}
		return home
	}
	want := schema(prior("current", state.SchemaVersion()))
	schemaDigest = fmt.Sprintf("%x", sha256.Sum256([]byte(want)))
	older := prior("older", state.SchemaVersion()-1, "DROP INDEX crew_tell_posts_pending", "DROP TABLE crew_tell_posts")
	if out, err := run(older, "state", "init"); err != nil {
		t.Fatalf("state init did not upgrade the prior schema: %v %s", err, out)
	}
	if got := schema(older); got != want {
		t.Fatalf("upgraded schema differs from a fresh one:\n%s\n%s", got, want)
	}
	newer := prior("newer", state.SchemaVersion()+1)
	newerPath := filepath.Join(newer, "state.db")
	original, err := os.ReadFile(newerPath)
	if err != nil {
		t.Fatal(err)
	}
	if out, err := run(newer, "state", "init"); err == nil || !strings.Contains(string(out), "unsupported state schema") {
		t.Fatalf("state init accepted a newer schema: %v %s", err, out)
	}
	if after, err := os.ReadFile(newerPath); err != nil || sha256.Sum256(after) != sha256.Sum256(original) {
		t.Fatalf("state init changed a newer database: %v", err)
	}

	fresh := filepath.Join(root, "fresh")
	out, err := run(fresh, "state", "init")
	if err != nil {
		gate := "fresh bootstrap capability"
		if runtime.GOOS == "windows" && strings.Contains(string(out), "private Windows home DACL") {
			gate = "private Windows home DACL"
		}
		if !strings.Contains(string(out), gate) {
			t.Fatalf("fresh state did not reach its capability gate: %v %s", err, out)
		}
		if out, err := run(fresh, "serve-browser"); err == nil || !strings.Contains(string(out), gate) || strings.Contains(string(out), "http://") {
			t.Fatalf("fresh startup did not fail before listening: %v %s", err, out)
		}
		if _, err := os.Stat(fresh); !os.IsNotExist(err) {
			t.Fatalf("failed bootstrap touched the fresh home: %v", err)
		}
		t.Logf("fresh start refused before creating the state directory: %s", strings.TrimSpace(string(out)))
		return
	}
	if out, err := run(fresh, "state", "inspect"); err != nil {
		t.Fatalf("inspect native-initialized state: %v %s", err, out)
	}
	freshURL := startRustBrowser(t, binary, fresh)
	if got := requestAsset(t, client, freshURL, http.MethodGet, "/healthz", nil); got.status != 200 {
		t.Fatalf("native-initialized state did not start the browser: %+v", got)
	}
}

func installBrowserParity(t *testing.T, root, host, library string) string {
	t.Helper()
	binary := filepath.Join(root, filepath.Base(host))
	copyParityFile(t, host, binary, 0700)
	libPath := filepath.Join(root, "agentpack-libs", "db", "1.2.3", rustParityLibraryName("db"))
	if err := os.MkdirAll(filepath.Dir(libPath), 0700); err != nil {
		t.Fatal(err)
	}
	digest := sha256.Sum256(copyParityFile(t, library, libPath, 0700))
	pin := fmt.Sprintf(`{"abi_major":1,"libraries":[{"name":"db","version":"1.2.3","sha256":{"%s/%s":"%x"}}]}`, runtime.GOOS, runtime.GOARCH, digest)
	if err := os.WriteFile(filepath.Join(root, "release-manifest.json"), []byte(pin), 0600); err != nil {
		t.Fatal(err)
	}
	return binary
}

func startBrowserParity(t *testing.T, root, goHome, rustHome, host, library string) (string, string) {
	t.Helper()
	socket, only := mesh.Tailscale.Socket, mesh.Tailscale.UseSocketOnly
	mesh.Tailscale.Socket, mesh.Tailscale.UseSocketOnly = filepath.Join(goHome, "offline.sock"), true
	t.Cleanup(func() { mesh.Tailscale.Socket, mesh.Tailscale.UseSocketOnly = socket, only })
	binary := installBrowserParity(t, root, host, library)
	if runtime.GOOS == "windows" && os.Getenv("AGENTPACK_UI") != "" {
		// Go's selected UI keeps a directory handle for the process lifetime.
		command := exec.CommandContext(t.Context(), os.Args[0], "-test.run=^TestRustBrowserStartupGoParity$")
		command.Env = append(os.Environ(), browserAssetsGoFixture+"="+goHome)
		command.Stderr = os.Stderr
		if err := command.Start(); err != nil {
			t.Fatal(err)
		}
		t.Cleanup(func() { _ = command.Process.Kill(); _ = command.Wait() })
		if err := gateway.WaitForGateway(t.Context(), goHome); err != nil {
			t.Fatal(err)
		}
		origin, err := gateway.GatewayURL(goHome)
		if err != nil {
			t.Fatal(err)
		}
		return origin, startRustBrowser(t, binary, rustHome)
	}
	ctx, cancel := context.WithCancel(t.Context())
	done := make(chan error, 1)
	go func() {
		done <- gateway.ServeGateway(ctx, gateway.GatewayOptions{Home: goHome, Address: "127.0.0.1:0", Version: "fixture", Assets: gateway.WebAssets()})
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
	rustURL := startRustBrowser(t, binary, rustHome)
	if err := gateway.WaitForGateway(ctx, goHome); err != nil {
		t.Fatal(err)
	}
	node, err := network.LoadNode(goHome)
	if err != nil {
		t.Fatal(err)
	}
	return "http://" + node.Address, rustURL
}

func startRustBrowser(t *testing.T, binary, home string) string {
	t.Helper()
	command := exec.CommandContext(t.Context(), binary, "serve-browser")
	command.Env = append(os.Environ(), "AGENTPACK_HOME="+home)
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
	return strings.TrimSpace(address)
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
