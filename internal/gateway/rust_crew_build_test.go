//go:build darwin || linux

package gateway

import (
	"bytes"
	"context"
	"encoding/json"
	"io"
	"net/http"
	"net/http/httptest"
	"net/url"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/gateway/mesh"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state"
)

func TestRustCrewBuildMeshGoParity(t *testing.T) {
	t.Setenv("AGENTPACK_TEST_ACP", "2")
	checkout, err := filepath.EvalSymlinks(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(checkout, "agentpack.toml"), nil, 0600); err != nil {
		t.Fatal(err)
	}
	folder, err := network.FolderIdentity(checkout)
	if err != nil {
		t.Fatal(err)
	}
	goProject := network.ProjectKey(t.Context(), "", "go-node", checkout)
	rustProject := network.ProjectKey(t.Context(), "", "rust-node", checkout)
	brief := state.CrewBuildBrief{Machine: "go-node", ProjectKey: goProject, Objective: "Check the checkout", DoneWhen: "Checks pass"}
	request := state.CrewBuild{CrewBuildBrief: brief, ThreadID: "rust-thread", AgentID: "lead", Harness: "codex", Title: "Check the checkout", State: "requested"}
	seed := func(g *Gateway, local string) {
		t.Helper()
		put := func(query string, args ...any) {
			t.Helper()
			if _, err := g.store.DB.Exec(query, args...); err != nil {
				t.Fatal(err)
			}
		}
		put(`INSERT INTO agent_defaults(key,value) VALUES ('agentpack_tools',0), ('code_mode',0) ON CONFLICT(key) DO UPDATE SET value=excluded.value`)
		put(`INSERT INTO crew_agents(id,account,spec) VALUES ('lead','mesh-owner','{"name":"Lead","harness":"codex","builds":"ask","builds_max":1,"rev":1}')`)
		put(`INSERT INTO crew_threads(id,account,node_id,spec) VALUES ('go-thread','mesh-owner','go-node','{"lead":"lead","rev":1}'), ('rust-thread','mesh-owner','rust-node','{"lead":"lead","rev":1}')`)
		put(`INSERT INTO crew_members(thread_id,agent_id,account,spec) VALUES ('go-thread','lead','mesh-owner','{"active":true,"joined_seq":1}'), ('rust-thread','lead','mesh-owner','{"active":true,"joined_seq":1}')`)
		put(`INSERT INTO sessions(id,node_id,directory,folder_id,project_key,harness,transport,ended_at) VALUES
			('go-checkout','go-node',?,?,?,'codex','acp',1), ('rust-checkout','rust-node',?,?,?,'codex','acp',1)`,
			checkout, folder, goProject, checkout, folder, rustProject)
		if local == "rust-node" {
			put(`INSERT INTO mesh_nodes(node_id) VALUES ('go-node') ON CONFLICT DO NOTHING`)
			put(`INSERT INTO crew_items(thread_id,seq,id,account,at,author_kind,author_id,kind,body,targets,op_id) VALUES
				('rust-thread',1,'build-approval','mesh-owner',1700000000000,'agent','lead','build_request',?,'[]','request-fixture')`, string(network.MustRawJSON(request)))
		}
	}
	var remote []goPeerExchange
	var mu sync.Mutex
	goNode, rustNode, owner, base, addr := rustMeshPairObserved(t, false, func(w http.ResponseWriter, r *http.Request, next http.Handler) {
		if r.URL.Path != crewBuildStartPath || os.Getenv("AGENTPACK_RECORD_PARITY") == "" {
			next.ServeHTTP(w, r)
			return
		}
		x := observeGoPeer(w, r, next)
		mu.Lock()
		remote = append(remote, x)
		mu.Unlock()
	}, func(g *Gateway) { seed(g, "rust-node") })
	seed(goNode, "go-node")
	goNode.options.Start = func(_ context.Context, info session.SessionInfo, _ string) (string, error) {
		return info.ID, nil
	}
	t.Cleanup(goNode.starting.Wait)

	// Approve on the Rust thread owner, which forwards the Build to the Go checkout.
	client := &http.Client{Timeout: 5 * time.Second}
	t.Cleanup(client.CloseIdleConnections)
	approve := func() state.CrewBuild {
		t.Helper()
		r, err := http.NewRequestWithContext(t.Context(), http.MethodPost, base+"/api/crew/threads/rust-thread/items/1/answer", strings.NewReader(`{"op_id":"Approve","value":"start"}`))
		if err != nil {
			t.Fatal(err)
		}
		r.AddCookie(&http.Cookie{Name: "agentpack_session", Value: "viewer"})
		r.Header.Set("Origin", base)
		res, err := client.Do(r)
		if err != nil {
			t.Fatal(err)
		}
		defer res.Body.Close()
		data, err := io.ReadAll(res.Body)
		var reply struct {
			Item struct{ Body state.CrewBuild }
		}
		if err != nil || res.StatusCode != 200 || json.Unmarshal(data, &reply) != nil || reply.Item.Body.State != "starting" {
			t.Fatalf("approve remote Build: %d %s %v", res.StatusCode, data, err)
		}
		return reply.Item.Body
	}
	goBuild := approve()
	if replay := approve(); replay.SessionID != goBuild.SessionID {
		t.Fatalf("repeated approval returned a different Build: %q", replay.SessionID)
	}

	// The Go session can replicate to Rust before the reverse claim. Use a separate Build ID.
	target := &url.URL{Scheme: "http", Host: addr}
	rustBuild := goBuild
	rustBuild.SessionID = "session-11111111111111111111111111111111"
	rustBuild.ThreadID, rustBuild.Machine, rustBuild.ProjectKey = "go-thread", "rust-node", rustProject
	t.Cleanup(func() {
		ctx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
		defer cancel()
		for ; ; time.Sleep(20 * time.Millisecond) {
			err := network.StopWorker(ctx, rustNode.options.Home, rustBuild.SessionID)
			if _, readErr := network.ReadWorkerRecord(rustNode.options.Home, rustBuild.SessionID); os.IsNotExist(readErr) {
				return
			}
			if ctx.Err() != nil {
				t.Errorf("stop Rust Build worker: %v", err)
				return
			}
		}
	})
	var incoming []goPeerExchange
	fromGo := func(build state.CrewBuild, status int) {
		t.Helper()
		r := httptest.NewRequest(http.MethodPost, "http://localhost"+crewBuildStartPath, bytes.NewReader(network.MustRawJSON(build)))
		r.Header.Set("Content-Type", "application/json")
		w := httptest.NewRecorder()
		mesh.ProxyTo(w, r.WithContext(session.WithActor(r.Context(), owner)), goNode, "rust-node", target)
		if w.Code != status {
			t.Fatalf("claim remote Build: %d %s", w.Code, w.Body.String())
		}
		incoming = append(incoming, goPeerExchange{Method: http.MethodPost, Path: crewBuildStartPath, Input: string(network.MustRawJSON(build)), Status: w.Code, Body: w.Body.String(),
			Request: map[string]string{"X-Agentpack-User": owner.User, "X-Agentpack-Incarnation": owner.Incarnation, "X-Agentpack-Browser": "1", "Content-Type": "application/json"}})
	}
	wrong := rustBuild
	wrong.ThreadID = "rust-thread"
	fromGo(wrong, http.StatusServiceUnavailable)
	fromGo(rustBuild, http.StatusNoContent)
	fromGo(rustBuild, http.StatusNoContent)

	verify := func(g *Gateway, build state.CrewBuild) string {
		t.Helper()
		info, err := session.StoredSession(t.Context(), g.store.Reader, build.SessionID)
		if err != nil || info.NodeID != build.Machine || info.Directory != checkout || info.ProjectKey != build.ProjectKey ||
			info.StartedBy == nil || !owner.SameAccount(*info.StartedBy) || !info.Tools || !info.CodeMode || info.ReplaceShell ||
			info.CrewLink == nil || *info.CrewLink != (session.CrewLink{ThreadID: build.ThreadID, AgentID: "lead"}) {
			t.Fatalf("target did not claim a linked Build: %+v (%v)", info, err)
		}
		var body string
		if err := g.store.Reader.QueryRow(`SELECT json_extract(body,'$.payload.text.text') FROM conversation_events
			WHERE session_id=? AND kind='queued_prompt' ORDER BY seq LIMIT 1`, info.ID).Scan(&body); err != nil {
			t.Fatal(err)
		}
		return strings.TrimPrefix(body, "Project: "+build.ProjectKey+"\n\n")
	}
	goPrompt, rustPrompt := verify(goNode, goBuild), verify(rustNode, rustBuild)
	if goPrompt != rustPrompt || !strings.Contains(goPrompt, "Checks pass") {
		t.Fatalf("Build prompts differ\nGo: %s\nRust: %s", goPrompt, rustPrompt)
	}
	if os.Getenv("AGENTPACK_RECORD_PARITY") != "" {
		replace := strings.NewReplacer(goProject, "$GO_PROJECT", rustProject, "$RUST_PROJECT", goBuild.SessionID, "$BUILD", rustBuild.SessionID, "$RUST_BUILD")
		mu.Lock()
		defer mu.Unlock()
		for i := range remote {
			remote[i].Input = replace.Replace(remote[i].Input)
		}
		for i := range incoming {
			incoming[i].Input = replace.Replace(incoming[i].Input)
			incoming[i].Body = "" // The live comparison is status-only for Build claims.
		}
		goBuild.ProjectKey, goBuild.SessionID = "$GO_PROJECT", "$BUILD"
		request.ProjectKey = "$GO_PROJECT"
		recordGoParity(t, "outgoing.json", remote)
		recordGoParity(t, "incoming.json", incoming)
		recordGoParity(t, "build.json", []any{request, goBuild, goPrompt})
	}

}
