package integration

import (
	"context"
	"crypto/sha256"
	"fmt"
	"io"
	"net/http"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/gateway"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/state"
	"github.com/olegpustovit/agentpack/internal/state/statetest"
)

func TestRustCrewThreadsGoParity(t *testing.T) {
	host := rustHost(t)
	library := os.Getenv("AGENTPACK_RUST_DB")
	if library == "" {
		t.Skip("set AGENTPACK_RUST_DB to the real DB dylib")
	}
	if runtime.GOOS == "windows" {
		t.Skip("shared managed gateway fixture checks Unix file modes")
	}
	root := t.TempDir()
	isolateCrewHome(t, root)
	t.Setenv("XDG_CONFIG_HOME", filepath.Join(root, "config"))
	goHome, rustHome := filepath.Join(root, "go"), filepath.Join(root, "rust")
	seed := seedCrewThreadReads(t, goHome)
	p := &crewParity{t: t, goHome: goHome}
	p.recordSetup(crewReplayInput{Node: "crew-fixture-laptop", SQL: seed})
	goRecord, rustRecord := startCrewThreadParity(t, root, goHome, rustHome, host, library)
	client := &http.Client{Timeout: 4 * time.Second, Transport: &http.Transport{DisableCompression: true}}
	t.Cleanup(client.CloseIdleConnections)
	type reply struct {
		status                    int
		body, media, tag, caching string
	}
	call := func(record network.NodeRecord, method, path, cookie string, bearer bool, headers map[string]string) reply {
		t.Helper()
		origin := "http://" + record.Address
		r, err := http.NewRequestWithContext(t.Context(), method, origin+path, nil)
		if err != nil {
			t.Fatal(err)
		}
		if cookie != "" {
			r.AddCookie(&http.Cookie{Name: "agentpack_session", Value: cookie})
		}
		if bearer {
			r.Header.Set("Authorization", "Bearer "+record.Secret)
		}
		for k, v := range headers {
			if v == "$origin" {
				v = origin
			}
			if k == "Host" {
				r.Host = v
			} else {
				r.Header.Set(k, v)
			}
		}
		response, err := client.Do(r)
		if err != nil {
			t.Fatal(err)
		}
		defer response.Body.Close()
		body, err := io.ReadAll(response.Body)
		if err != nil {
			t.Fatal(err)
		}
		return reply{response.StatusCode, string(body), response.Header.Get("Content-Type"), response.Header.Get("ETag"), response.Header.Get("Cache-Control")}
	}
	recordHeaders := func(token string, bearer bool, headers map[string]string) map[string]string {
		request := make(map[string]string)
		for k, v := range headers {
			if v == "$origin" {
				v = "$ORIGIN"
			}
			request[k] = v
		}
		if token != "" {
			request["Cookie"] = "agentpack_session=" + token
		}
		if bearer {
			request["Authorization"] = "Bearer $NODE_TOKEN"
		}
		return request
	}
	var before string
	compare := func(t *testing.T, method, path, token string, bearer bool, headers map[string]string, status int, contains string) reply {
		t.Helper()
		want := call(goRecord, method, path, token, bearer, headers)
		got := call(rustRecord, method, path, token, bearer, headers)
		if want.status != status || got != want || !strings.Contains(got.body, contains) {
			t.Fatalf("%s %s expected status %d and %q\nGo   %+v\nRust %+v", method, path, status, contains, want, got)
		}
		if p.input != nil {
			p.observations = append(p.observations, goParityHTTP{Method: method, Path: path, Request: recordHeaders(token, bearer, headers),
				Status: want.status, Body: []string{want.body}, Headers: []string{want.media, want.tag, want.caching}, BeforeSQL: before})
		}
		before = ""
		return got
	}
	const collection = "/api/crew/threads"
	const thread = collection + "/offline"
	const timeline = thread + "/items"
	const receipt = thread + "/turns/finished/receipt"
	for _, tc := range []struct{ path, includes string }{
		{collection, `"threads":[{"id":"offline"`},
		{thread, `"asks":2,"asking_agent":"reviewer","working":true,"working_agent":"lead"`},
		{collection + "/archived", `"archived_at":"2023-11-14T22:13:20.12Z"`},
		{thread + "?node=offline-machine", `"working_builds":1`},
		{timeline, `"high_water":12,"items":[{"thread_id":"offline","seq":1`},
		{thread + "/it%65ms?after=%ZZ&limit=1", `"high_water":12,"items":[{"thread_id":"offline","seq":12`},
		{timeline + "?limit=1", `"high_water":12,"items":[{"thread_id":"offline","seq":12`},
		{timeline + "?after=1&after=999&limit=1", `"high_water":12,"items":[{"thread_id":"offline","seq":2`},
		{timeline + "?after=12&limit=900", `"high_water":12,"items":[]`},
		{collection + "/%6fffline", `"last_item":{"thread_id":"offline","seq":8`},
		{thread + "/turns/ask/receipt", `"usage":{"used":null,"size":null,"input":null,"output":null,"cost":1e-8}`},
		{receipt, `"session_id":"restored-session","usage":{"used":20,"size":100,"input":null,"output":2,"cost":0.125}`},
	} {
		t.Run(tc.path, func(t *testing.T) {
			read := compare(t, "GET", tc.path, "owner", false, nil, 200, tc.includes)
			if read.tag == "" || read.caching != "no-cache, private" || read.media != "application/json" || strings.Contains(read.body, "other-account-secret") {
				t.Fatalf("unexpected Crew cache headers or foreign data: %+v", read)
			}
			head := compare(t, "HEAD", tc.path, "owner", false, nil, 200, "")
			if head.body != "" || head.tag != read.tag {
				t.Fatalf("HEAD changed body or ETag: %+v", head)
			}
			if cached := compare(t, "GET", tc.path, "owner", false, map[string]string{"If-None-Match": `"stale", W/` + read.tag}, 304, ""); cached.body != "" || cached.tag != read.tag {
				t.Fatalf("conditional read changed body or ETag: %+v", cached)
			}
		})
	}
	for _, path := range []string{collection + "/private", collection + "/private/items", thread + "/turns/private-turn/receipt", collection + "/archived/turns/finished/receipt", thread + "/turns/queued/receipt"} {
		compare(t, "GET", path, "owner", false, nil, 404, `{"error":"not_found"}`)
	}
	for _, path := range []string{timeline + "?after=-1", timeline + "?after=9223372036854775808", timeline + "?limit=no", timeline + "?limit=0"} {
		compare(t, "GET", path, "owner", false, nil, 400, `{"error":"invalid_request"}`)
	}
	for _, path := range []string{collection, thread, timeline + "?limit=0", receipt} {
		compare(t, "GET", path, "member", false, nil, 404, `{"error":"not_found"}`)
		for _, token := range []string{"", "disabled", "expired", "revoked"} {
			compare(t, "GET", path, token, false, nil, 401, "login required")
		}
	}
	compare(t, "GET", collection, "", false, map[string]string{"X-Agentpack-User": "owner@example.com"}, 401, "login required")
	compare(t, "GET", collection, "", true, nil, 200, `"threads"`)
	compare(t, "GET", collection, "", true, map[string]string{"Origin": "$origin"}, 401, "login required")
	for _, header := range []map[string]string{{"Host": "other.example"}, {"Origin": "http://other.example"}, {"X-Forwarded-Host": "other.example"}} {
		if got := call(rustRecord, "GET", collection, "", true, header); got.status < 400 || got.tag != "" || strings.Contains(got.body, `"threads"`) {
			t.Fatalf("nonlocal provenance exposed Crew data: %+v", got)
		}
		if p.input != nil {
			p.observations = append(p.observations, goParityHTTP{Method: "GET", Path: collection, Request: recordHeaders("", true, header), Headers: []string{}, Denied: true})
		}
	}
	compare(t, "POST", timeline, "owner", false, map[string]string{"Origin": "$origin"}, 503, "thread_offline")
	before = "UPDATE local_node SET account_email='member@example.com' WHERE id=1"
	for _, home := range []string{goHome, rustHome} {
		store, err := state.Open(home)
		if err != nil {
			t.Fatal(err)
		}
		if _, err := store.DB.Exec(before); err != nil {
			_ = store.Close()
			t.Fatal(err)
		}
		if err := store.Close(); err != nil {
			t.Fatal(err)
		}
	}
	compare(t, "GET", collection, "", true, nil, 404, `{"error":"not_found"}`)
	compare(t, "GET", collection, "owner", false, nil, 200, `"threads"`)
}

func startCrewThreadParity(t *testing.T, root, goHome, rustHome, host, library string) (network.NodeRecord, network.NodeRecord) {
	t.Helper()
	if home := os.Getenv("AGENTPACK_TEST_HOME"); home != "" {
		root = filepath.Join(home, "crew-rust-host")
	}
	if _, err := os.Stat(filepath.Join(root, "release-manifest.json")); os.IsNotExist(err) {
		if err := os.MkdirAll(root, 0700); err != nil {
			t.Fatal(err)
		}
		installBrowserParity(t, root, host, library)
	} else if err != nil {
		t.Fatal(err)
	}
	return startCrewThreadParityBinary(t, goHome, rustHome, filepath.Join(root, filepath.Base(host)))
}

func startCrewThreadParityBinary(t *testing.T, goHome, rustHome, binary string) (network.NodeRecord, network.NodeRecord) {
	t.Helper()
	t.Setenv("AGENTPACK_TEST_CREW_POLL", "50ms")
	if err := os.Mkdir(rustHome, 0700); err != nil {
		t.Fatal(err)
	}
	copyParityFile(t, filepath.Join(goHome, "state.db"), filepath.Join(rustHome, "state.db"), 0600)

	ctx, cancel := context.WithCancel(t.Context())
	done := make(chan error, 1)
	go func() { done <- runLifecycleGoFixture(ctx, goHome) }()
	t.Cleanup(func() {
		cancel()
		if err := <-done; err != nil {
			t.Error(err)
		}
	})
	t.Cleanup(func() {
		entries, err := os.ReadDir(filepath.Join(rustHome, "network", "sessions"))
		if err != nil && !os.IsNotExist(err) {
			t.Error(err)
		}
		for _, entry := range entries {
			if entry.IsDir() {
				stopFixtureWorker(t, rustHome, entry.Name())
			}
		}
	})
	rustRecord, _, _ := startManagedRust(t, binary, rustHome)
	if _, err := gateway.NodeRequest(t.Context(), goHome, "GET", "/healthz"); err != nil {
		if err := gateway.WaitForGateway(t.Context(), goHome); err != nil {
			t.Fatal(err)
		}
	}
	goRecord, err := network.LoadNode(goHome)
	if err != nil {
		t.Fatal(err)
	}
	return goRecord, rustRecord
}

// Both gateways keep their own state, so comparing a request can overlap their work.
func parityReplies[T any](fromGo, fromRust func() T) (T, T) {
	ready := make(chan T, 1)
	go func() { ready <- fromGo() }()
	rust := fromRust()
	return <-ready, rust
}

func seedCrewThreadReads(t *testing.T, home string) []string {
	t.Helper()
	if err := os.MkdirAll(home, 0700); err != nil {
		t.Fatal(err)
	}
	store := statetest.Open(t, home)
	if err := store.BindNode(t.Context(), "crew-fixture-laptop"); err != nil {
		t.Fatal(err)
	}
	exec := func(query string, args ...any) {
		t.Helper()
		if _, err := store.DB.Exec(query, args...); err != nil {
			t.Fatal(err)
		}
	}
	const issued, expired, future int64 = 1700000000000, 1700086400000, 9000000000000
	for _, token := range []string{"owner", "member", "disabled", "expired", "revoked"} {
		email, role, epoch := token+"@example.com", "member", int64(0)
		if token == "owner" || token == "disabled" {
			role = "owner"
		}
		if token == "revoked" {
			epoch = issued + 1
		}
		expiry := future
		if token == "expired" {
			expiry = expired
		}
		exec("INSERT INTO users(email,role,incarnation,disabled,sessions_valid_after,created_at) VALUES(?,?,?,?,?,?)", email, role, token+"-fixture", token == "disabled", epoch, issued)
		hash := sha256.Sum256([]byte(token))
		exec("INSERT INTO auth_sessions(token_hash,email,created_at,expires_at) VALUES(?,?,?,?)", hash[:], email, issued, expiry)
	}
	const owner = "owner-fixture"
	const other = "member-fixture"
	const ts = int64(1700000000120)
	const addThread = "INSERT INTO crew_threads(id,account,created_at,node_id,spec) VALUES(?,?,?,?,?)"
	exec(addThread, "offline", owner, ts, "offline-machine", `{"id":"stale-id","title":"Review <plan>","lead":"lead","harness":"codex","model":"fixture","summary":"Review & decide","summary_through":1,"rev":2,"account":"ignored"}`)
	exec(addThread, "archived", owner, ts-1, "offline-machine", `{"title":"Archive","archived_at":1700000000120}`)
	exec(addThread, "private", other, ts+1, "offline-machine", `{"title":"other-account-secret"}`)
	const addMember = "INSERT INTO crew_members(thread_id,agent_id,account,spec) VALUES(?,?,?,?)"
	exec(addMember, "offline", "reviewer", owner, `{"thread_id":"stale","agent_id":"stale","active":true,"joined_seq":2,"rev":1}`)
	exec(addMember, "offline", "lead", owner, `{"active":true,"joined_seq":0,"rev":2}`)
	exec(addMember, "offline", "other-account-secret", other, `{"active":true}`)
	add := func(account string, seq int64, id, authorKind, author, kind, body, targets string, replyTo int64, op string) {
		t.Helper()
		exec("INSERT INTO crew_items(thread_id,seq,id,account,at,author_kind,author_id,kind,body,targets,reply_to,op_id) VALUES('offline',?,?,?,?,?,?,?,?,?,?,?)", seq, id, account, ts+3, authorKind, author, kind, body, targets, replyTo, op)
	}
	add(owner, 1, "post", "owner", "", "message", `{ "text": "Check <x> & whitespace and a \" quote", "n": 1.0, "a": {} }`, `["lead"]`, 0, "post")
	add(owner, 2, "ask-post", "agent", "reviewer", "question", `{"text":"Continue?"}`, "[]", 1, "question:ask")
	add(owner, 3, "request", "agent", "reviewer", "build_request", `{"title":"Needs approval"}`, "[]", 0, "request")
	add(owner, 4, "request-done", "agent", "reviewer", "build_request", `{"title":"Already answered"}`, "[]", 0, "already")
	add(owner, 5, "answer", "owner", "", "answer", `{"value":"yes"}`, "null", 4, "answer")
	add(owner, 7, "build-start", "agent", "lead", "build", `{"session_id":"build-1","state":"starting"}`, "[]", 0, "start")
	add(owner, 8, "build-update", "agent", "reviewer", "build", `{"session_id":"build-1","state":"working"}`, "[]", 0, "update")
	add(owner, 12, "notice", "system", "", "notice", `{"text":"Queue acknowledgement"}`, "[]", 0, "queued-follow-up:notice")
	add(other, 99, "foreign-item", "agent", "other-account-secret", "message", `{"text":"other-account-secret"}`, "[]", 0, "foreign")
	const addTurn = "INSERT INTO crew_turns(id,account,thread_id,agent_id,trigger_seq,execution) VALUES(?,?,?,?,?,?)"
	exec(addTurn, "finished", owner, "offline", "lead", 1, `{"status":"finished","session_id":"restored-session","started_at":1700000000120,"ended_at":1700000000123,"receipt":{"z":{ "second": 2.0, "first": "<done>" },"usage":{"used":999},"session_id":"old","body":"ok"},"usage":{"used":20,"size":100,"output":2,"cost":0.125}}`)
	exec(addTurn, "ask", owner, "offline", "reviewer", 2, `{"status":"needs_you","receipt":{},"usage":{"cost":1e-8}}`)
	exec(addTurn, "queued", owner, "offline", "reviewer", 3, `{"status":"queued","receipt":null}`)
	exec(addTurn, "running", owner, "offline", "lead", 4, `{"status":"running"}`)
	exec(addTurn, "archive-failed", owner, "archived", "lead", 1, `{"status":"failed"}`)
	exec(addTurn, "private-turn", other, "offline", "other-account-secret", 200, `{"status":"running","receipt":{"secret":"other-account-secret"}}`)
	var seed []string
	if goParityFixtureDir(t) != "" {
		seed = []string{"DELETE FROM auth_sessions; DELETE FROM users; DELETE FROM mesh_settings WHERE key='main_node'"}
		// These are the synthetic rows inserted above, with SQLite quoting the raw JSON and hashes.
		for _, table := range []struct{ name, fields string }{
			{"users", "email,role,incarnation,disabled,sessions_valid_after,created_at"},
			{"auth_sessions", "token_hash,email,created_at,expires_at"},
			{"crew_threads", "id,account,created_at,node_id,spec"},
			{"crew_members", "thread_id,agent_id,account,spec"},
			{"crew_items", "thread_id,seq,id,account,at,author_kind,author_id,kind,body,targets,reply_to,op_id"},
			{"crew_turns", "id,account,thread_id,agent_id,trigger_seq,execution"},
		} {
			columns := strings.Split(table.fields, ",")
			for i, column := range columns {
				columns[i] = "quote(" + column + ")"
			}
			query := fmt.Sprintf("SELECT %s FROM %s ORDER BY %s", strings.Join(columns, " || ',' || "), table.name, table.fields)
			rows, err := store.Reader.Query(query)
			if err != nil {
				t.Fatal(err)
			}
			for rows.Next() {
				var values string
				if err := rows.Scan(&values); err != nil {
					t.Fatal(err)
				}
				seed = append(seed, fmt.Sprintf("INSERT INTO %s(%s) VALUES (%s)", table.name, table.fields, values))
			}
			if err := rows.Err(); err != nil {
				t.Fatal(err)
			}
		}
	}
	if err := store.Close(); err != nil {
		t.Fatal(err)
	}
	return seed
}
