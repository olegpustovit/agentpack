package integration

import (
	"fmt"
	"net"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"sync/atomic"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/gateway/crew"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/session"
)

func TestRustCrewTellWakeGoParity(t *testing.T) {
	if runtime.GOOS == "windows" || os.Getenv("AGENTPACK_RUST_DB") == "" {
		t.Skip("requires the native DB library and the Unix mesh fixture")
	}
	const source, peer, chat = "fixture-tell-source", "fixture-tell-peer", "session-tell-wake"
	const token = chat + ".fixture-secret"
	receiverHome := t.TempDir()
	seedLifecycleState(t, receiverHome, peer)
	remoteThread := []string{
		`INSERT INTO crew_agents(id,account,spec) VALUES('remote-agent','owner-fixture','{"name":"Remote"}')`,
		`INSERT INTO crew_threads(id,account,node_id,spec) VALUES('remote-thread','owner-fixture','fixture-tell-peer','{"lead":"remote-agent","rev":1}')`,
		`INSERT INTO crew_members(thread_id,agent_id,account,spec) VALUES('remote-thread','remote-agent','owner-fixture','{"active":true,"joined_seq":1}')`,
	}
	execCrew(t, receiverHome, remoteThread...)
	receiver := openCrewThreadStore(t, receiverHome)
	mux := http.NewServeMux()
	crew.New(receiver, offlineCrewHost{}, nil).Register(mux, &crew.WakeScheduler{})
	var online atomic.Bool
	var refused, delivered atomic.Int32
	target := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path != "/api/crew/threads/remote-thread/items" {
			http.NotFound(w, r)
			return
		}
		if r.Header.Get("X-Agentpack-User") != "owner@example.com" || r.Header.Get("X-Agentpack-Incarnation") != "owner-fixture" ||
			r.Header.Get("Cookie") != "" || r.Header.Get("Authorization") != "" {
			t.Error("Crew relay did not preserve the mesh account boundary")
			w.WriteHeader(http.StatusForbidden)
			return
		}
		if !online.Load() {
			refused.Add(1)
			w.WriteHeader(http.StatusServiceUnavailable)
			return
		}
		delivered.Add(1)
		actor := session.Actor{Account: true, Kind: "peer", User: "owner@example.com", Incarnation: "owner-fixture", StableNodeID: source}
		mux.ServeHTTP(w, r.WithContext(session.WithActor(r.Context(), actor)))
	}))
	t.Cleanup(target.Close)
	socketDir, err := os.MkdirTemp("/tmp", "ap-crew-peer-")
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = os.RemoveAll(socketDir) })
	socket := filepath.Join(socketDir, "ts.sock")
	listener, err := net.Listen("unix", socket)
	if err != nil {
		t.Fatal(err)
	}
	daemon := &http.Server{Handler: http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path != "/localapi/v0/status" {
			http.NotFound(w, r)
			return
		}
		fmt.Fprintf(w, `{"BackendState":"Running","Self":{"ID":%q,"UserID":7},"Peer":{"nodekey:%s":{"ID":%q,"UserID":7,"Online":true,"TailscaleIPs":["100.64.0.1"]}}}`,
			source, strings.Repeat("1", 64), peer)
	})}
	go daemon.Serve(listener)
	t.Cleanup(func() { _ = daemon.Close() })
	_, port, err := net.SplitHostPort(target.Listener.Addr().String())
	if err != nil {
		t.Fatal(err)
	}
	t.Setenv("TS_SOCKET", socket)
	t.Setenv("AGENTPACK_TEST_MESH_PORTS", port+",0")
	p := startCrewParity(t, source, func(home string) {
		execCrew(t, home, remoteThread...)
		execCrew(t, home,
			`INSERT INTO node_settings(node_id,key,value) VALUES('fixture-tell-source','sharing','{"enabled":true,"allow":["fixture-tell-peer"]}')`,
			`UPDATE crew_threads SET node_id='fixture-tell-source',spec=json_set(spec,'$.archived_at',0) WHERE id='legacy'`,
			`INSERT INTO crew_wakes(id,account,thread_id,agent_id,spec) VALUES('retry','owner-fixture','legacy','lead','{"schedule_key":"retry-key","id":"retry","thread_id":"legacy","agent_id":"lead","name":"Retry pending Crew posts","kind":"build_finished","enabled":true,"rev":1}')`,
			`INSERT INTO sessions(id,node_id,name,transport,tools,started_by) VALUES ('session-tell-wake','fixture-tell-source','Owner chat','acp',1,'{"kind":"browser","incarnation":"owner-fixture","user":"owner@example.com","account":true}')`,
			`INSERT INTO conversation_events(session_id,seq,body) VALUES ('session-tell-wake',1,'{"seq":1,"kind":"queued_prompt","payload":{"queueId":"owner-fixture-queue","mentions":[{"id":"remote-agent"}]}}')`)
	})
	var op string
	for _, lane := range []struct {
		home string
		node network.NodeRecord
	}{{p.goHome, p.goRecord}, {p.rustHome, p.rust}} {
		root := filepath.Join(lane.home, "network", "sessions", chat)
		if err := os.MkdirAll(root, 0700); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(filepath.Join(root, "tools.token"), []byte(token), 0600); err != nil {
			t.Fatal(err)
		}
		reply, err := p.call(lane.node, lane.home, "POST", "/mcp", `{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"tell_agent","arguments":{"agent":"@Remote","text":"Check this"}}}`,
			"", "Authorization", "Bearer "+token, "Content-Type", "application/json", "Accept", "application/json, text/event-stream")
		if err != nil || reply.status != 200 || !strings.Contains(reply.body, "reconnects") {
			t.Fatalf("%s: expected offline tell_agent to queue: %+v (%v)", lane.home, reply, err)
		}
		store := openCrewThreadStore(t, lane.home)
		var pending, text string
		if err := store.Reader.QueryRow("SELECT op_id,text FROM crew_tell_posts WHERE seq=0 AND failure=0").Scan(&pending, &text); err != nil ||
			!strings.Contains(text, "Check this") || op != "" && pending != op {
			t.Fatalf("pending Crew receipt missing or differs: %q, %v", pending, err)
		}
		op = pending
	}
	if refused.Load() < 2 || delivered.Load() != 0 {
		t.Fatalf("expected both offline deliveries to queue, refused=%d delivered=%d", refused.Load(), delivered.Load())
	}
	online.Store(true)
	p.check("POST", "/api/crew/wakes/retry/run", "", "owner", 202, "", "Idempotency-Key", "claim-retry")
	deadline := time.Now().Add(time.Second)
	for _, home := range []string{p.goHome, p.rustHome} {
		store := openCrewThreadStore(t, home)
		for {
			var seq int64
			var actor, text string
			if err := store.Reader.QueryRow("SELECT seq,actor,text FROM crew_tell_posts WHERE op_id=?", op).Scan(&seq, &actor, &text); err != nil {
				t.Fatal(err)
			}
			if seq == 1 && actor == "" && text == "" {
				break
			}
			if time.Now().After(deadline) {
				t.Fatalf("%s: wake did not deliver the queued post, seq=%d", home, seq)
			}
			time.Sleep(5 * time.Millisecond)
		}
	}
	items, _, err := receiver.CrewItems(t.Context(), "owner-fixture", "remote-thread", 0, 10)
	if err != nil || len(items) != 1 || items[0].OpID != op || !strings.Contains(string(items[0].Body), "Check this") || delivered.Load() != 2 {
		t.Fatalf("expected one post after retry by both hosts: %+v (%v), forwards=%d", items, err, delivered.Load())
	}
}
