package integration

import (
	"encoding/json"
	"io"
	"net/http"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strings"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/cache/indexdb"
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
	const events = `{"seq":1,"ts":1000,"kind":"agent_message_chunk","payload":{"text":{"text":"Verified the checkout."}}}`
	if err := os.WriteFile(fixture, []byte(events), 0600); err != nil {
		t.Fatal(err)
	}
	t.Setenv("AGENTPACK_TEST_ACP", "2")
	t.Setenv("AGENTPACK_TEST_ACP_FIXTURE", fixture)
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	t.Setenv("AGENTPACK_PUBLIC_URL", "")
	t.Setenv("TS_SOCKET", filepath.Join(root, "offline.sock"))
	goHome, rustHome := filepath.Join(root, "go"), filepath.Join(root, "rust")
	isolateCrewHome(t, root)
	t.Setenv("AGENTPACK_HOME", goHome)
	const node = "fixture-build-node"
	seedLifecycleState(t, goHome, node)
	checkout, err := filepath.EvalSymlinks(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	const ssh = "#!/bin/sh\n[ \"$1\" = -G ] && [ \"$2\" = -- ] && [ \"$3\" = fixture-build-ssh ] || exit 1\nprintf 'hostname github.com\\n'\n"
	if err := os.WriteFile(filepath.Join(root, "ssh"), []byte(ssh), 0700); err != nil {
		t.Fatal(err)
	}
	t.Setenv("PATH", root+string(os.PathListSeparator)+os.Getenv("PATH"))
	const remote = "git@fixture-build-ssh:prior-owner/prior-build.git"
	for _, args := range [][]string{{"init", "-q"}, {"remote", "add", "origin", remote}} {
		if output, err := exec.Command("git", append([]string{"-C", checkout}, args...)...).CombinedOutput(); err != nil {
			t.Fatalf("git %v: %v %s", args, err, output)
		}
	}
	index, err := indexdb.Open(false)
	if err != nil {
		t.Fatal(err)
	}
	const indexSeed = "INSERT INTO github_metadata(bucket,key,body) VALUES(CAST('github_repo_name' AS BLOB),CAST('prior-owner'||char(0)||'prior-build' AS BLOB),CAST('{\"name\":\"new-owner/new-build\",\"checked_at_unix\":2000000000}' AS BLOB))"
	if _, err := index.Exec(indexSeed); err != nil {
		_ = index.Close()
		t.Fatal(err)
	}
	if err := index.Close(); err != nil {
		t.Fatal(err)
	}
	const project = "github.com/new-owner/new-build"
	folder, err := network.FolderIdentity(checkout)
	if err != nil {
		t.Fatal(err)
	}
	store := openCrewThreadStore(t, goHome)
	put := func(query string, args ...any) {
		t.Helper()
		if _, err := store.DB.Exec(query, args...); err != nil {
			t.Fatal(err)
		}
	}
	put(`INSERT INTO node_settings(node_id,key,value) VALUES (?,'sharing','{"enabled":false}')`, node)
	put(`INSERT INTO sessions(id,node_id,directory,folder_id,project_key,harness,transport,ended_at) VALUES ('session-checkout',?,?,?,?,'codex','acp',1)`, node, checkout, folder, project)
	put(`INSERT INTO crew_agents(id,account,spec) VALUES ('lead','owner-fixture','{"name":"Lead","harness":"codex","builds":"ask","builds_max":1,"rev":1}')`)
	put(`INSERT INTO crew_threads(id,account,node_id,spec) VALUES ('builds','owner-fixture',?,'{"lead":"lead","title":"Builds","rev":1}')`, node)
	put(`INSERT INTO crew_members(thread_id,agent_id,account,spec) VALUES ('builds','lead','owner-fixture','{"active":true,"joined_seq":1,"rev":1}')`)
	body := state.CrewBuild{CrewBuildBrief: state.CrewBuildBrief{Machine: node, ProjectKey: project,
		Objective: "Check the checkout", DoneWhen: "Checks pass", Verify: "Check fixture"},
		ThreadID: "builds", AgentID: "lead", Harness: "codex", Title: "Check the checkout", State: "requested"}
	put(`INSERT INTO crew_items(thread_id,seq,id,account,at,author_kind,author_id,kind,body,targets,op_id) VALUES
	  ('builds',1,'build-approval','owner-fixture',1700000000000,'agent','lead','build_request',?,'[]','request-fixture')`, string(network.MustRawJSON(body)))
	var seed []string
	if goParityFixtureDir(t) != "" {
		for _, table := range []struct{ name, fields string }{
			{"sessions", "id,node_id,directory,folder_id,project_key,harness,transport,ended_at"},
			{"node_settings", "node_id,key,value"},
			{"crew_agents", "id,account,spec"},
			{"crew_threads", "id,account,node_id,spec"},
			{"crew_members", "thread_id,agent_id,account,spec"},
			{"crew_items", "thread_id,seq,id,account,at,author_kind,author_id,kind,body,targets,op_id"},
		} {
			seed = append(seed, goParitySeedRows(t, store.DB, table.name, table.fields)...)
		}
		seed[0] = strings.NewReplacer("'"+checkout+"'", "'$CHECKOUT'", "'"+folder+"'", "'$FOLDER'").Replace(seed[0])
	}
	if err := store.Close(); err != nil {
		t.Fatal(err)
	}
	goRecord, rustRecord := startCrewThreadParity(t, root, goHome, rustHome, host, library)
	if err := os.MkdirAll(filepath.Join(rustHome, "cache"), 0700); err != nil {
		t.Fatal(err)
	}
	copyParityFile(t, filepath.Join(goHome, "cache", "index.db"), filepath.Join(rustHome, "cache", "index.db"), 0600)
	client := &http.Client{Timeout: 5 * time.Second}
	t.Cleanup(client.CloseIdleConnections)
	const approvalPath = "/api/crew/threads/builds/items/1/answer"
	const approval = `{"op_id":"Approve","value":"start"}`
	var denied json.RawMessage
	approve := func(record network.NodeRecord, token string, status int) state.CrewBuild {
		t.Helper()
		origin := "http://" + record.Address
		request, err := http.NewRequestWithContext(t.Context(), http.MethodPost, origin+approvalPath, strings.NewReader(approval))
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
		if record == goRecord && token == "member" {
			denied = data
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
	goState, rustState := snapshot(goHome, goBuild), snapshot(rustHome, rustBuild)
	if goState != rustState {
		t.Fatalf("Build differs\nGo   %s\nRust %s", goState, rustState)
	}
	if goParityFixtureDir(t) == "" {
		return
	}
	config, err := os.ReadFile(filepath.Join(checkout, ".git", "config"))
	if err != nil {
		t.Fatal(err)
	}
	goBuild.SessionID = "$SESSION"
	recordGoParity(t, "build.json", map[string]any{
		"node": node, "sql": seed, "events": events, "config": string(config), "ssh": ssh, "index": indexSeed,
		"path": approvalPath, "approval": approval, "denied": denied, "build": goBuild, "state": goState,
	})
}
