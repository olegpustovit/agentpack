package gateway

import (
	"context"
	"encoding/json"
	"fmt"
	"net"
	"net/http"
	"net/http/httptest"
	"net/url"
	"strings"
	"sync/atomic"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/acp"
	"github.com/olegpustovit/agentpack/internal/gateway/mesh"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state"
	"tailscale.com/client/local"
)

func TestMeshReadsSurviveOwnerShutdownAndRefuseWrites(t *testing.T) {
	source, server, _ := syncGateway(t, "remote")
	home := t.TempDir()
	target, origin := identityGateway(t, home, nil)
	target.store = target.auth.store
	target.options.Library.Store = replicaStore(t)
	if err := target.options.Library.Store.EnrollPeer("remote"); err != nil {
		t.Fatal(err)
	}
	owner := session.BrowserActor(testBrowserEmail)
	info := session.SessionInfo{ID: "session-remote", Name: "Saved chat", Directory: "/remote/project", ProjectOrigin: "github.com/octo/project", Harness: "codex", Transport: "acp", AgentSessionID: "native-remote", StartedBy: &owner, LastUsed: time.Now()}
	if err := session.UpsertSession(t.Context(), source.auth.store.DB, info); err != nil {
		t.Fatal(err)
	}
	entry := acp.LogEntry{Seq: 1, Kind: "message", Payload: json.RawMessage(`{"text":"persisted history"}`)}
	body, err := json.Marshal(entry)
	if err != nil {
		t.Fatal(err)
	}
	if _, err := source.auth.store.DB.Exec("INSERT INTO conversation_events(session_id,seq,body) VALUES (?,1,?)", info.ID, string(body)); err != nil {
		t.Fatal(err)
	}
	if _, err := source.auth.store.DB.Exec("UPDATE sessions SET last_seq=1,ended_at=1"); err != nil {
		t.Fatal(err)
	}
	if _, err := source.auth.store.DB.Exec(`INSERT INTO limits(node_id,harness,snapshot,collected_at) VALUES ('remote','codex','{"harness":"codex","state":"available","windows":[]}',1)`); err != nil {
		t.Fatal(err)
	}
	endpoint, _ := url.Parse(server.URL)
	if _, _, err := pullState(t.Context(), target.auth.store, server.Client(), endpoint, nil); err != nil {
		t.Fatal(err)
	}
	server.Close()
	handler := target.Handler()
	request := func(method, path, body string) *httptest.ResponseRecorder {
		t.Helper()
		r := httptest.NewRequest(method, origin.String()+path, strings.NewReader(body))
		r.Header.Set("Authorization", "Bearer "+target.local.Secret)
		// This test acts as the owning browser account, rather than the OS account.
		r = r.WithContext(session.WithActor(r.Context(), owner))
		w := httptest.NewRecorder()
		handler.ServeHTTP(w, r)
		return w
	}
	for _, path := range []string{"/api/sessions", "/api/sessions?node=remote", "/api/sessions?node=remote&directory=%2Fremote%2Fproject"} {
		w := request("GET", path, "")
		if w.Code != 200 {
			t.Fatalf("sessions: %d %s", w.Code, w.Body.String())
		}
		var entries []session.SessionInfo
		if err := json.Unmarshal(w.Body.Bytes(), &entries); err != nil {
			t.Fatal(err)
		}
		if len(entries) != 1 || entries[0].NodeID != "remote" || entries[0].Reachable || entries[0].ProjectOrigin != info.ProjectOrigin {
			t.Fatalf("offline sessions: %+v", entries)
		}
	}
	for _, path := range []string{"/api/recent?node=remote", "/api/agent-sessions?node=remote", "/api/limits?node=remote"} {
		w := request("GET", path, "")
		if w.Code != 200 || !strings.Contains(w.Body.String(), `"node_id":"remote"`) || !strings.Contains(w.Body.String(), `"reachable":false`) {
			t.Fatalf("offline read %s: %d %s", path, w.Code, w.Body.String())
		}
	}
	row := request("GET", "/api/sessions/session-remote?node=remote", "")
	if row.Code != 200 || !strings.Contains(row.Body.String(), `"reachable":false`) || !strings.Contains(row.Body.String(), "Saved chat") {
		t.Fatalf("offline session row: %d %s", row.Code, row.Body)
	}
	for _, suffix := range []string{"", "?node=remote", "?node=remote&stream=1"} {
		w := request("GET", "/api/sessions/session-remote/conversation"+suffix, "")
		if w.Code != 200 || !strings.Contains(w.Body.String(), "persisted history") {
			t.Fatalf("offline conversation: %d %s", w.Code, w.Body.String())
		}
	}
	failing := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) { w.WriteHeader(503) }))
	fallbackURL, _ := url.Parse(failing.URL)
	for _, disconnect := range []bool{false, true} {
		if disconnect {
			failing.Close()
		}
		r := httptest.NewRequest("GET", origin.String()+"/api/sessions/session-remote/conversation", nil)
		r.SetPathValue("id", info.ID)
		w := httptest.NewRecorder()
		mesh.ProxyTo(w, r, target, "remote", fallbackURL)
		if w.Code != 200 || !strings.Contains(w.Body.String(), "persisted history") {
			t.Fatalf("history proxy fallback: %d %s", w.Code, w.Body.String())
		}
	}
	for _, path := range []string{"/conversation/prompt", "/restart", "/stop", "/fork"} {
		w := request("POST", "/api/sessions/session-remote"+path, `{}`)
		if w.Code != 503 {
			t.Fatalf("offline write %s: %d %s", path, w.Code, w.Body.String())
		}
	}
	w := request("PATCH", "/api/sessions/session-remote?node=remote", `{"name":"Renamed offline"}`)
	if w.Code != 200 {
		t.Fatalf("replicated rename: %d %s", w.Code, w.Body.String())
	}
	var name string
	if err := target.auth.store.Reader.QueryRow("SELECT name FROM sessions WHERE id=?", info.ID).Scan(&name); err != nil || name != "Renamed offline" {
		t.Fatalf("rename was not saved: %q %v", name, err)
	}
	for _, closed := range []bool{true, false} {
		w := request("PATCH", "/api/sessions/session-remote?node=remote", fmt.Sprintf(`{"closed":%t}`, closed))
		if w.Code != 200 {
			t.Fatalf("set closed=%t: %d %s", closed, w.Code, w.Body.String())
		}
		for _, path := range []string{"/api/sessions?node=remote&directory=%2Fremote%2Fproject", "/api/sessions"} {
			w := request("GET", path, "")
			var rows []session.SessionInfo
			if err := json.Unmarshal(w.Body.Bytes(), &rows); w.Code != 200 || err != nil || len(rows) != 1 || rows[0].ClosedAt.IsZero() == closed || rows[0].EndedAt.IsZero() {
				t.Fatalf("closed=%t in %s: %d %s", closed, path, w.Code, w.Body)
			}
		}
	}
}

func TestMeshSessionWriteUsesReachableOwnerWithoutRecentReplication(t *testing.T) {
	const id = "session-remote"
	g, origin := identityGateway(t, t.TempDir(), nil)
	owner := session.BrowserActor(testBrowserEmail)
	if err := session.UpsertSession(t.Context(), g.store.DB, session.SessionInfo{ID: id, StartedBy: &owner}); err != nil {
		t.Fatal(err)
	}
	if _, err := g.store.DB.Exec("UPDATE sessions SET node_id='remote' WHERE id=?", id); err != nil {
		t.Fatal(err)
	}
	if err := mesh.WriteSharingConfig(g.store, mesh.SharingConfig{Enabled: true, Allow: []string{"remote"}}); err != nil {
		t.Fatal(err)
	}
	const path = "/api/sessions/" + id + "/conversation/prompt"
	var calls atomic.Int32
	peer := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path != path || r.URL.Query().Has("node") || r.Header.Get("X-Agentpack-User") != testBrowserEmail || r.Header.Get("Authorization") != "" {
			t.Error("request did not preserve the path and trusted actor")
		}
		if calls.Add(1) == 1 {
			http.Error(w, "peer handled the request", http.StatusConflict)
			return
		}
		conn, _, err := http.NewResponseController(w).Hijack()
		if err != nil {
			t.Error(err)
			return
		}
		_ = conn.Close()
	}))
	t.Cleanup(peer.Close)
	var dialer net.Dialer
	tailnet := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
		w.Header().Set("Content-Type", "application/json")
		fmt.Fprintf(w, `{"BackendState":"Running","Self":{"ID":"local"},"Peer":{"nodekey:%s":{"ID":"remote","Online":true,"TailscaleIPs":["100.64.0.2"]}}}`, strings.Repeat("1", 64))
	}))
	t.Cleanup(tailnet.Close)
	mesh.Tailscale = local.Client{UseSocketOnly: true, Dial: func(ctx context.Context, _, _ string) (net.Conn, error) {
		return dialer.DialContext(ctx, "tcp", tailnet.Listener.Addr().String())
	}}
	transport := mesh.MutationTransport
	isolated := transport.Clone()
	isolated.DialContext = func(ctx context.Context, _, addr string) (net.Conn, error) {
		if addr != net.JoinHostPort("100.64.0.2", mesh.Port) {
			return nil, fmt.Errorf("unexpected peer address %s", addr)
		}
		return dialer.DialContext(ctx, "tcp", peer.Listener.Addr().String())
	}
	mesh.MutationTransport = isolated
	t.Cleanup(func() {
		isolated.CloseIdleConnections()
		mesh.MutationTransport, mesh.Tailscale = transport, noTailscale()
	})
	request := func(node string, status int, message string) {
		t.Helper()
		r := httptest.NewRequest(http.MethodPost, origin.String()+path+"?node="+node, strings.NewReader(`{"text":"hello"}`))
		r.Header.Set("Authorization", "Bearer "+g.local.Secret)
		w := httptest.NewRecorder()
		g.Handler().ServeHTTP(w, r.WithContext(session.WithActor(r.Context(), owner)))
		if w.Code != status || !strings.Contains(w.Body.String(), message) {
			t.Fatalf("session write: got %d %s, want %d %q", w.Code, w.Body, status, message)
		}
	}
	request("wrong", http.StatusBadRequest, "session belongs to another node")
	request("remote", http.StatusConflict, "peer handled the request")
	request("remote", http.StatusBadGateway, "The request may have gone through")
	peer.Close()
	request("remote", http.StatusServiceUnavailable, "The machine is offline or restarting")
	if got := calls.Load(); got != 2 {
		t.Fatalf("peer saw %d calls, want 2", got)
	}
}

func TestMeshLivenessExpiresAndLocalFoldersKeepFilesystemChecks(t *testing.T) {
	g, _ := identityGateway(t, t.TempDir(), nil)
	local, err := g.store.NodeID(t.Context())
	if err != nil {
		t.Fatal(err)
	}
	g.replicaStatus.Store("peer", replicaContact{Reachable: true, At: time.Now().Add(-time.Minute)})
	if online, _ := g.nodeContact("peer", local); !online {
		t.Fatal("successful recent sync not reachable")
	}
	g.replicaStatus.Store("peer", replicaContact{Reachable: true, At: time.Now().Add(-2 * time.Minute)})
	if online, _ := g.nodeContact("peer", local); online {
		t.Fatal("stale sync stayed reachable")
	}
	g.replicaStatus.Store("peer", replicaContact{At: time.Now(), Error: "offline"})
	if online, _ := g.nodeContact("peer", local); online {
		t.Fatal("failed sync stayed reachable")
	}
	last := time.Now().Add(-time.Minute)
	g.replicaStatus.Store("peer", replicaContact{At: time.Now(), LastSuccess: last, Error: "offline"})
	if _, got := g.nodeContact("peer", local); !got.Equal(last) {
		t.Fatal("failed contact replaced last successful sync time")
	}
	if err := session.UpsertSession(t.Context(), g.store.DB, session.SessionInfo{ID: "session-missing", Directory: "/missing/project"}); err != nil {
		t.Fatal(err)
	}
	folders, err := g.meshRecent(t.Context(), "")
	if err != nil {
		t.Fatal(err)
	}
	if len(folders) != 1 || folders[0].Available || !folders[0].Reachable {
		t.Fatalf("local filesystem grant bypassed: %+v", folders)
	}
}

func TestMeshNodeInventoryKeepsOfflineMachinesAfterRestart(t *testing.T) {
	g, _ := identityGateway(t, t.TempDir(), nil)
	if _, err := g.store.DB.Exec("INSERT INTO mesh_nodes(node_id,name,app_version) VALUES ('asleep','Sleeping computer','v1.0.0')"); err != nil {
		t.Fatal(err)
	}
	nodes, err := g.meshNodes(t.Context(), nil)
	if err != nil || len(nodes) != 1 || nodes[0].Online || nodes[0].Name != "Sleeping computer" {
		t.Fatalf("offline inventory: %+v %v", nodes, err)
	}
	g.replicaStatus.Store("asleep", replicaContact{Reachable: true, At: time.Now()})
	nodes, err = g.meshNodes(t.Context(), nil)
	if err != nil || len(nodes) != 1 || !nodes[0].Online {
		t.Fatalf("reachable inventory: %+v %v", nodes, err)
	}
}

func TestMeshRecentSessionListKeepsOlderBookmarks(t *testing.T) {
	g, origin := identityGateway(t, t.TempDir(), nil)
	store := g.store.DB
	now := time.Now()
	const project = "/work/project"
	for i := range 101 {
		info := session.SessionInfo{ID: fmt.Sprintf("session-old-%03d", i), Transport: "acp", LastUsed: now.Add(time.Duration(i) * time.Second)}
		switch i {
		case 0:
			info.Directory = project
		case 1:
			info.Directory, info.WorktreeOf = "/agentpack/worktrees/0123456789abcdef/topic", project
		case 2:
			info.Directory, info.DefinitionRoot = `C:\agentpack\worktrees\0123456789abcdef\legacy`, project
		case 3:
			info.Directory, info.DefinitionRoot = project+"/subproject", project
		case 4:
			info.Directory = project
		case 5:
			info.Directory, info.ParentID = project, "session-old-000"
		case 6:
			info.Directory, info.WorktreeOf, info.ParentID = "/agentpack/worktrees/0123456789abcdef/helper", project, "session-missing-parent"
		}
		if err := session.UpsertSession(t.Context(), store, info); err != nil {
			t.Fatal(err)
		}
	}
	if _, err := store.Exec("UPDATE sessions SET ended_at=last_used; UPDATE sessions SET closed_at=last_used WHERE id='session-old-000'"); err != nil {
		t.Fatal(err)
	}
	if err := session.UpsertSession(t.Context(), store, session.SessionInfo{ID: "session-live", Transport: "acp"}); err != nil {
		t.Fatal(err)
	}
	request := func(path string) *httptest.ResponseRecorder {
		t.Helper()
		r := httptest.NewRequest(http.MethodGet, origin.String()+path, nil)
		r.Header.Set("Authorization", "Bearer "+g.local.Secret)
		w := httptest.NewRecorder()
		g.Handler().ServeHTTP(w, r)
		return w
	}
	list := request("/api/sessions")
	var rows []session.SessionInfo
	if err := json.Unmarshal(list.Body.Bytes(), &rows); err != nil || len(rows) != 101 || rows[len(rows)-1].ID != "session-live" {
		t.Fatalf("recent list status=%d rows=%d err=%v", list.Code, len(rows), err)
	}
	for _, row := range rows {
		if row.ID == "session-old-000" {
			t.Fatal("oldest closed chat remained in the recent list")
		}
	}
	// A mesh-wide cap must not push an older chat out of its own node's list.
	if _, err := store.Exec(`UPDATE sessions SET node_id='other-node' WHERE id='session-old-000';
		INSERT INTO sessions(id,node_id,transport,hidden,ended_at) VALUES ('session-hidden','other-node','acp',1,1);
		INSERT INTO sessions(id,node_id,transport,parent_id) VALUES ('session-child-shell','other-node','shell','session-old-000')`); err != nil {
		t.Fatal(err)
	}
	nodeRows, err := g.Sessions(t.Context(), "other-node", true)
	if err != nil || len(nodeRows) != 1 || nodeRows[0].ID != "session-old-000" {
		t.Fatalf("node list returned %d rows, err=%v", len(nodeRows), err)
	}
	if _, err := store.Exec("UPDATE sessions SET node_id=" + state.LocalNodeSQL + " WHERE id='session-old-000'"); err != nil {
		t.Fatal(err)
	}
	old := request("/api/sessions/session-old-000")
	var row session.SessionInfo
	if err := json.Unmarshal(old.Body.Bytes(), &row); old.Code != http.StatusOK || err != nil || row.ID != "session-old-000" {
		t.Fatalf("old bookmark status=%d id=%q err=%v", old.Code, row.ID, err)
	}
	if _, err := store.Exec("UPDATE sessions SET hidden=1 WHERE id='session-old-004'; UPDATE sessions SET archived_at=last_used WHERE id='session-old-001'; UPDATE sessions SET ended_at=0 WHERE id='session-old-005'"); err != nil {
		t.Fatal(err)
	}
	history := request("/api/sessions?directory=" + url.QueryEscape(project))
	if err := json.Unmarshal(history.Body.Bytes(), &rows); history.Code != http.StatusOK || err != nil || len(rows) != 3 {
		t.Fatalf("project history status=%d rows=%+v err=%v", history.Code, rows, err)
	}
	if rows[0].ID != "session-old-002" || rows[1].ID != "session-old-001" || rows[1].ArchivedAt.IsZero() || rows[2].ID != "session-old-000" || rows[2].ClosedAt.IsZero() {
		t.Fatalf("wrong sessions or order in project history: %+v", rows)
	}
}

func TestMeshRecentSessionListIncludesOlderDescendants(t *testing.T) {
	g, origin := identityGateway(t, t.TempDir(), nil)
	if _, err := g.store.DB.Exec(`
		WITH RECURSIVE newer(n) AS (VALUES(10) UNION ALL SELECT n+1 FROM newer WHERE n<109)
		INSERT INTO sessions(id,transport,last_used,ended_at)
		SELECT 'new-'||n,'acp',n,n FROM newer;
		INSERT INTO sessions(id,transport,last_used,ended_at,parent_id,origin_id,closed_at,hidden,account_private) VALUES
			('root','acp',110,0,'','',0,0,0),
			('old-child','acp',5,5,'root','',0,0,0),
			('old-top-level','acp',4,4,'','old-child',4,0,0),
			('hidden','acp',3,3,'root','',0,1,0),
			('private','acp',3,3,'root','',0,0,1),
			('shell','shell',3,0,'root','',0,0,0),
			('unrelated','acp',3,3,'','',0,0,0);
		UPDATE sessions SET node_id=` + state.LocalNodeSQL); err != nil {
		t.Fatal(err)
	}
	r := httptest.NewRequest(http.MethodGet, origin.String()+"/api/sessions", nil)
	r.Header.Set("Authorization", "Bearer "+g.local.Secret)
	w := httptest.NewRecorder()
	g.Handler().ServeHTTP(w, r)
	var rows []session.SessionInfo
	if err := json.Unmarshal(w.Body.Bytes(), &rows); w.Code != http.StatusOK || err != nil || len(rows) != 103 {
		t.Fatalf("recent list status=%d rows=%d err=%v", w.Code, len(rows), err)
	}
	child, topLevel := rows[101], rows[102]
	if rows[0].ID != "root" || child.ID != "old-child" || child.EndedAt.IsZero() || topLevel.ID != "old-top-level" || topLevel.ClosedAt.IsZero() {
		t.Fatalf("unexpected family rows: first=%q, last=%q and %q", rows[0].ID, child.ID, topLevel.ID)
	}
}
