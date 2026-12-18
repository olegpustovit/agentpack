package integration

import (
	"encoding/json"
	"io"
	"net/http"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/state"
)

func TestRustCrewBuildGoParity(t *testing.T) {
	host := rustHost(t)
	library := os.Getenv("AGENTPACK_RUST_DB")
	if library == "" || runtime.GOOS == "windows" {
		t.Skip("requires the native DB library and the Unix managed gateway fixture")
	}
	root := t.TempDir()
	fixture := filepath.Join(root, "replay.jsonl")
	if err := os.WriteFile(fixture, []byte(`{"seq":1,"ts":1000,"kind":"agent_message_chunk","payload":{"text":{"text":"Verified the checkout."}}}`), 0600); err != nil {
		t.Fatal(err)
	}
	t.Setenv("AGENTPACK_TEST_ACP", "2")
	t.Setenv("AGENTPACK_TEST_ACP_FIXTURE", fixture)
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	t.Setenv("AGENTPACK_PUBLIC_URL", "")
	t.Setenv("TS_SOCKET", filepath.Join(root, "offline.sock"))
	checkout, err := filepath.EvalSymlinks(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(checkout, "agentpack.toml"), nil, 0600); err != nil {
		t.Fatal(err)
	}
	const node = "fixture-build-node"
	project := network.ProjectKey(t.Context(), "", node, checkout)
	folder, err := network.FolderIdentity(checkout)
	if err != nil || project == "" {
		t.Fatalf("checkout: %q, %v", project, err)
	}
	goHome, rustHome := filepath.Join(root, "go"), filepath.Join(root, "rust")
	seedLifecycleState(t, goHome, node)
	store := openCrewThreadStore(t, goHome)
	put := func(query string, args ...any) {
		t.Helper()
		if _, err := store.DB.Exec(query, args...); err != nil {
			t.Fatal(err)
		}
	}
	put(`INSERT INTO sessions(id,node_id,directory,folder_id,project_key,harness,transport,ended_at) VALUES ('session-checkout',?,?,?,?,'codex','acp',1)`, node, checkout, folder, project)
	put(`INSERT INTO crew_agents(id,account,spec) VALUES ('lead','owner-fixture','{"name":"Lead","harness":"codex","builds":"ask","builds_max":1,"rev":1}')`)
	put(`INSERT INTO crew_threads(id,account,node_id,spec) VALUES ('builds','owner-fixture',?,'{"lead":"lead","title":"Builds","rev":1}')`, node)
	put(`INSERT INTO crew_members(thread_id,agent_id,account,spec) VALUES ('builds','lead','owner-fixture','{"active":true,"joined_seq":1,"rev":1}')`)
	body := state.CrewBuild{CrewBuildBrief: state.CrewBuildBrief{Machine: node, ProjectKey: project,
		Objective: "Check the checkout", DoneWhen: "Checks pass", Verify: "Check fixture"},
		ThreadID: "builds", AgentID: "lead", Harness: "codex", Title: "Check the checkout", State: "requested"}
	put(`INSERT INTO crew_items(thread_id,seq,id,account,at,author_kind,author_id,kind,body,targets,op_id) VALUES
	  ('builds',1,'build-approval','owner-fixture',1700000000000,'agent','lead','build_request',?,'[]','request-fixture')`, string(network.MustRawJSON(body)))
	if err := store.Close(); err != nil {
		t.Fatal(err)
	}
	goRecord, rustRecord := startCrewThreadParity(t, root, goHome, rustHome, host, library)
	client := &http.Client{Timeout: 5 * time.Second}
	t.Cleanup(client.CloseIdleConnections)
	approve := func(record network.NodeRecord, token string, status int) state.CrewBuild {
		t.Helper()
		origin := "http://" + record.Address
		request, err := http.NewRequestWithContext(t.Context(), http.MethodPost, origin+"/api/crew/threads/builds/items/1/answer", strings.NewReader(`{"op_id":"Approve","value":"start"}`))
		if err != nil {
			t.Fatal(err)
		}
		request.Header.Set("Origin", origin)
		request.AddCookie(&http.Cookie{Name: "agentpack_session", Value: token})
		response, err := client.Do(request)
		if err != nil {
			t.Fatal(err)
		}
		defer response.Body.Close()
		data, err := io.ReadAll(response.Body)
		if err != nil || response.StatusCode != status {
			t.Fatalf("approve: %d %s %v", response.StatusCode, data, err)
		}
		var out struct {
			Item struct{ Body state.CrewBuild }
		}
		if err := json.Unmarshal(data, &out); err != nil {
			t.Fatal(err)
		}
		return out.Item.Body
	}
	for _, record := range []network.NodeRecord{goRecord, rustRecord} {
		approve(record, "member", 404)
	}
	goBuild, rustBuild := approve(goRecord, "owner", 200), approve(rustRecord, "owner", 200)
	snapshot := func(home string, build state.CrewBuild) string {
		t.Helper()
		if !strings.HasPrefix(build.SessionID, "session-") || build.State != "starting" {
			t.Fatalf("%s: Build was not claimed: %+v", home, build)
		}
		db := openCrewThreadStore(t, home)
		var prompt, link, key, owner string
		if err := db.Reader.QueryRow(`SELECT e.body, s.crew_link,s.project_key,json_extract(s.started_by,'$.incarnation')
		  FROM sessions s JOIN conversation_events e ON e.session_id=s.id AND e.kind='queued_prompt' WHERE s.id=? ORDER BY e.seq LIMIT 1`, build.SessionID).Scan(&prompt, &link, &key, &owner); err != nil {
			t.Fatal(err)
		}
		var text struct {
			Payload struct{ Text struct{ Text string } }
		}
		if err := json.Unmarshal([]byte(prompt), &text); err != nil {
			t.Fatal(err)
		}
		deadline := time.Now().Add(5 * time.Second)
		for {
			items, _, err := db.CrewItems(t.Context(), "owner-fixture", "builds", 0, 100)
			if err != nil {
				t.Fatal(err)
			}
			for _, item := range items {
				if item.Kind == "build" && item.AuthorKind == "system" {
					var result state.CrewBuild
					if err := json.Unmarshal(item.Body, &result); err != nil {
						t.Fatal(err)
					}
					if result.State != "finished" || result.Result != "Verified the checkout." || result.SessionID != build.SessionID {
						t.Fatalf("%s: unexpected Build result: %+v", home, result)
					}
					return text.Payload.Text.Text + "\n" + link + "\n" + key + "\n" + owner + "\n" + result.Result
				}
			}
			if time.Now().After(deadline) {
				t.Fatalf("%s: Build result did not reach its thread", home)
			}
			time.Sleep(50 * time.Millisecond)
		}
	}
	if goState, rustState := snapshot(goHome, goBuild), snapshot(rustHome, rustBuild); goState != rustState {
		t.Fatalf("Build differs\nGo   %s\nRust %s", goState, rustState)
	}
}
