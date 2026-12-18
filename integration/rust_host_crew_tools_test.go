package integration

import (
	"context"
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

	"github.com/olegpustovit/agentpack/internal/network"
)

// The fake adapter calls Code Mode through the MCP server supplied on session/new.
// It echoes origin metadata where the adapter and worker support it.
func TestRustCrewToolsGoParity(t *testing.T) {
	host := rustHost(t)
	db, secrets := os.Getenv("AGENTPACK_RUST_DB"), os.Getenv("AGENTPACK_RUST_SECRETS")
	pm, guest := os.Getenv("AGENTPACK_RUST_PM"), os.Getenv("AGENTPACK_RUST_CODEMODE")
	if runtime.GOOS == "windows" || db == "" || secrets == "" || pm == "" || guest == "" {
		t.Skip("requires POSIX and pinned DB, Secrets, PM and Code Mode libraries")
	}
	claude := filepath.Join(filepath.Dir(db), rustParityLibraryName("harness_claude"))
	if _, err := os.Stat(claude); err != nil {
		t.Skip("build the Claude harness dylib beside ap_db")
	}
	python, err := exec.LookPath("python3")
	if err != nil {
		t.Skip("requires Python 3 for the fake ACP adapter")
	}
	root := isolatedConversationHome(t)
	goHome, rustHome := filepath.Join(root, "go"), filepath.Join(root, "rust")
	t.Setenv("AGENTPACK_HOME", goHome)
	t.Setenv("AGENTPACK_TEST_ACP", "")
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	t.Setenv("AGENTPACK_IMPL_PM", "go")
	t.Setenv("AGENTPACK_LIB_HARNESS_CLAUDE", filepath.Join(t.TempDir(), "unavailable-library"))
	t.Setenv("AGENTPACK_PUBLIC_URL", "")
	t.Setenv("TS_SOCKET", filepath.Join(root, "offline.sock"))
	t.Setenv("PATH", root+string(os.PathListSeparator)+os.Getenv("PATH"))
	fake := filepath.Join(root, "node")
	t.Setenv("CLAUDE_CODE_PATH", fake)
	writeACPFile(t, fake, "#!"+python+"\n"+crewMCPFakeAdapter)
	seedLifecycleState(t, goHome, "fixture-tools-node")
	execCrew(t, goHome,
		"INSERT INTO crew_agents(id,account,spec) VALUES ('lead','owner-fixture','{\"name\":\"Lead\",\"harness\":\"claude\",\"builds\":\"never\",\"rev\":1}')",
		"INSERT INTO crew_threads(id,account,node_id,spec) VALUES ('tools','owner-fixture','fixture-tools-node','{\"lead\":\"lead\",\"rev\":1}')",
		"INSERT INTO crew_members(thread_id,agent_id,account,spec) VALUES ('tools','lead','owner-fixture','{\"active\":true,\"joined_seq\":1}')",
		`INSERT INTO crew_agents(id,account,spec) VALUES ('router','owner-fixture','{"name":"Router","harness":"claude","builds":"ask","rev":1}')`,
		`INSERT INTO crew_agents(id,account,spec) VALUES ('peer','owner-fixture','{"name":"Peer","harness":"claude","rev":1}')`,
		`INSERT INTO crew_threads(id,account,node_id,spec) VALUES ('routing','owner-fixture','fixture-tools-node','{"lead":"router","rev":1}')`,
		`INSERT INTO crew_members(thread_id,agent_id,account,spec) VALUES ('routing','router','owner-fixture','{"active":true,"joined_seq":1}'), ('routing','peer','owner-fixture','{"active":true,"joined_seq":1}')`,
	)
	execCrew(t, goHome, `INSERT INTO sessions(id,node_id,directory,project_key,harness,transport,ended_at)
		VALUES ('tool-build-checkout','fixture-tools-node','/fixture/checkout','fixture','claude','acp',1)`)
	seedTestAdapters(t, goHome)
	pinMCPCodeGuest(t, goHome, guest)
	binary := installCredentialsParity(t, root, host, db, secrets)
	for name, library := range map[string]string{"pm": pm, "harness_claude": claude, "codemode": guest} {
		installProjectParityLibrary(t, root, name, library)
	}
	goRecord, rustRecord := startCrewThreadParityBinary(t, goHome, rustHome, binary)
	seedTestAdapters(t, rustHome)
	client := &http.Client{Timeout: 4 * time.Second}
	t.Cleanup(client.CloseIdleConnections)
	request := func(t *testing.T, record network.NodeRecord, method, path, body string) (int, []byte, http.Header) {
		t.Helper()
		origin := "http://" + record.Address
		req, err := http.NewRequestWithContext(t.Context(), method, origin+path, strings.NewReader(body))
		if err != nil {
			t.Fatal(err)
		}
		req.Header.Set("Origin", origin)
		req.Header.Set("Content-Type", "application/json")
		req.AddCookie(&http.Cookie{Name: "agentpack_session", Value: "owner"})
		res, err := client.Do(req)
		if err != nil {
			t.Fatal(err)
		}
		defer res.Body.Close()
		result, err := io.ReadAll(res.Body)
		if err != nil {
			t.Fatal(err)
		}
		return res.StatusCode, result, res.Header
	}
	type lane struct {
		name, home string
		node       network.NodeRecord
	}
	lanes := []lane{{"go", goHome, goRecord}, {"rust", rustHome, rustRecord}}
	check := func(name string, run func(*testing.T, lane)) {
		t.Run(name, func(t *testing.T) {
			t.Parallel()
			for _, lane := range lanes {
				t.Run(lane.name, func(t *testing.T) {
					t.Parallel()
					run(t, lane)
				})
			}
		})
	}
	check("progress-and-staging", func(t *testing.T, lane lane) {
		store := openCrewThreadStore(t, lane.home)
		if status, body, _ := request(t, lane.node, "POST", "/api/crew/threads/tools/items", `{"op_id":"tool-visit","text":"Run the fake tool turn"}`); status != 200 {
			t.Fatalf("start tools fixture: %d %s", status, body)
		}
		deadline := time.Now().Add(20 * time.Second)
		for {
			status, body, headers := request(t, lane.node, "GET", "/api/crew/threads/tools/progress", "")
			workspace := filepath.Join(lane.home, "crew", "agents", "lead")
			if _, ready := os.Stat(filepath.Join(workspace, "steer-fixture")); status == 200 && ready == nil {
				var result struct {
					Turn string `json:"turn_id"`
					Text string
				}
				if json.Unmarshal(body, &result) != nil || result.Turn == "" || result.Text != "Drawing the sketch" || headers.Get("Cache-Control") != "no-store" {
					t.Fatalf("%s: invalid progress %s", lane.home, body)
				}
				if status, body, _ := request(t, lane.node, "POST", "/api/crew/threads/tools/items", `{"op_id":"tool-steer","text":"Save skill fixture"}`); status != 200 {
					t.Fatalf("post during progress: %d %s", status, body)
				}
				if err := os.WriteFile(filepath.Join(workspace, "finish-fixture"), nil, 0600); err != nil {
					t.Fatal(err)
				}
				break
			}
			var state string
			_ = store.Reader.QueryRow("SELECT json_extract(execution,'$.status') FROM crew_turns WHERE thread_id='tools'").Scan(&state)
			if (status != 204 && status != 200) || state == "failed" || state == "completed" || time.Now().After(deadline) {
				_, diagnostics, _ := request(t, lane.node, "GET", "/api/logs/issues", "")
				t.Fatalf("%s: progress HTTP %d, turn %s, diagnostics %s", lane.home, status, state, diagnostics)
			}
			time.Sleep(5 * time.Millisecond)
		}
		for {
			turns, err := store.CrewTurns(t.Context(), "owner-fixture", "tools", "")
			if err != nil {
				t.Fatal(err)
			}
			if len(turns) == 2 && turns[0].Status == "completed" && turns[1].Status == "completed" {
				final, err := store.CrewItemByOp(t.Context(), "owner-fixture", "tools", "final:"+turns[1].ID)
				if err != nil || !strings.Contains(string(final.Body), "The skill was saved.") {
					t.Fatalf("%s: the follow-up did not save its skill: %s (%v)", lane.home, final.Body, err)
				}
				break
			}
			if len(turns) != 0 && turns[len(turns)-1].Status == "failed" || time.Now().After(deadline) {
				_, diagnostics, _ := request(t, lane.node, "GET", "/api/logs/issues", "")
				t.Fatalf("%s: tool turn did not finish, diagnostics %s", lane.home, diagnostics)
			}
			time.Sleep(5 * time.Millisecond)
		}
		if status, body, _ := request(t, lane.node, "GET", "/api/crew/threads/tools/progress", ""); status != 204 {
			t.Fatalf("%s: progress survived turn: %d %s", lane.home, status, body)
		}
		items, _, err := store.CrewItems(t.Context(), "owner-fixture", "tools", 0, 20)
		if err != nil {
			t.Fatal(err)
		}
		var updates, memories, charters, finals, followUps int
		for _, item := range items {
			switch {
			case strings.HasPrefix(item.OpID, "update:") && strings.Contains(string(item.Body), "The sketch is ready."):
				updates++
			case strings.HasPrefix(item.OpID, "queued-follow-up:") && strings.Contains(string(item.Body), "Follow-up received."):
				followUps++
			case item.Kind == "memory":
				memories++
			case strings.HasPrefix(item.OpID, "charter:") && strings.Contains(string(item.Body), "updated its job"):
				charters++
			case strings.HasPrefix(item.OpID, "final:") && strings.Contains(string(item.Body), "The tools succeeded."):
				finals++
			}
		}
		if updates != 1 || memories != 3 || charters != 1 || finals != 1 || followUps != 1 {
			t.Fatalf("%s: unexpected progress, memory, charter and reply: %+v", lane.home, items)
		}
		workspace := filepath.Join(lane.home, "crew", "agents", "lead")
		staging, cancel := context.WithDeadline(t.Context(), deadline)
		defer cancel()
		awaitFixtureFile(t, staging, filepath.Join(workspace, "skill-staged"))
		skill, err := os.ReadFile(filepath.Join(workspace, ".agents", "skills", "sketch-fixture", "SKILL.md"))
		if err != nil || !strings.Contains(string(skill), "Draw a small reference sketch.") {
			t.Fatalf("%s: fixture skill was not saved: %v", lane.home, err)
		}
	})
	check("routing", func(t *testing.T, lane lane) {
		store := openCrewThreadStore(t, lane.home)
		for i, command := range []string{"Ask peer fixture", "Handoff fixture"} {
			post, err := json.Marshal(map[string]string{"op_id": command, "text": command})
			if err != nil {
				t.Fatal(err)
			}
			if status, body, _ := request(t, lane.node, "POST", "/api/crew/threads/routing/items", string(post)); status != 200 {
				t.Fatalf("post routed turn: %d %s", status, body)
			}
			deadline := time.Now().Add(8 * time.Second)
			for {
				turns, err := store.CrewTurns(t.Context(), "owner-fixture", "routing", "")
				if err != nil {
					t.Fatal(err)
				}
				if len(turns) == 2*(i+1) && turns[len(turns)-1].Status == "completed" {
					root, next := turns[len(turns)-2], turns[len(turns)-1]
					if root.Status != "completed" || root.AgentID != "router" || next.AgentID != "peer" || next.ChainRoot != root.ID || next.ChainDepth != 2 {
						t.Fatalf("%s: tool did not deliver the handoff chain", lane.home)
					}
					reply, err := store.CrewItemByOp(t.Context(), "owner-fixture", "routing", "final:"+next.ID)
					if err != nil || !strings.Contains(string(reply.Body), "Routed peer reply") || i == 0 && (len(reply.To) != 1 || reply.To[0] != "router") || i == 1 && len(reply.To) != 0 {
						t.Fatalf("%s: routed final reply targets %v: %v", lane.home, reply.To, err)
					}
					break
				}
				if time.Now().After(deadline) {
					_, diagnostics, _ := request(t, lane.node, "GET", "/api/logs/issues", "")
					t.Fatalf("%s: no completed handoff, diagnostics %s", lane.home, diagnostics)
				}
				time.Sleep(5 * time.Millisecond)
			}
		}
		t.Run("live-stop", func(t *testing.T) {
			if status, body, _ := request(t, lane.node, "POST", "/api/crew/threads/routing/items", `{"op_id":"stop-live","text":"Stop fixture","to":["peer"]}`); status != 200 {
				t.Fatalf("start stop fixture: %d %s", status, body)
			}
			workspace := filepath.Join(lane.home, "crew", "agents", "peer")
			stopCtx, cancel := context.WithTimeout(t.Context(), 5*time.Second)
			defer cancel()
			awaitFixtureFile(t, stopCtx, filepath.Join(workspace, "stop-started"))
			if status, body, _ := request(t, lane.node, "POST", "/api/crew/threads/routing/stop", ""); status != 204 {
				t.Fatalf("stop online turn: %d %s", status, body)
			}
			awaitFixtureFile(t, stopCtx, filepath.Join(workspace, "stop-ack"))
			turns, err := store.CrewTurns(t.Context(), "owner-fixture", "routing", "")
			if err != nil || len(turns) != 5 || turns[4].Status != "canceled" || turns[4].Attempt != 1 || turns[4].SessionID != turns[3].SessionID {
				t.Fatalf("%s: expected one canceled live attempt: %+v (%v)", lane.home, turns, err)
			}
			items, _, err := store.CrewItems(t.Context(), "owner-fixture", "routing", 0, 20)
			if err != nil || len(items) == 0 || items[len(items)-1].OpID != "stop-live" {
				t.Fatalf("%s: stopped attempt posted a reply: %+v (%v)", lane.home, items, err)
			}
		})
		t.Run("owner-question", func(t *testing.T) {
			if status, body, _ := request(t, lane.node, "POST", "/api/crew/threads/routing/items", `{"op_id":"tool-question","text":"Question fixture","to":["router"]}`); status != 200 {
				t.Fatalf("post question: %d %s", status, body)
			}
			deadline := time.Now().Add(8 * time.Second)
			for {
				items, _, err := store.CrewItems(t.Context(), "owner-fixture", "routing", 0, 20)
				if err != nil {
					t.Fatal(err)
				}
				if len(items) > 0 && items[len(items)-1].Kind == "question" && strings.Contains(string(items[len(items)-1].Body), "Which sketch should I draw?") {
					turns, err := store.CrewTurns(t.Context(), "owner-fixture", "routing", "")
					if err != nil || len(turns) != 6 || turns[5].Status != "needs_you" {
						t.Fatalf("%s: owner question did not end the active turn", lane.home)
					}
					break
				}
				if time.Now().After(deadline) {
					_, diagnostics, _ := request(t, lane.node, "GET", "/api/logs/issues", "")
					t.Fatalf("%s: expected one owner question, diagnostics %s", lane.home, diagnostics)
				}
				time.Sleep(5 * time.Millisecond)
			}
		})
	})
}

func awaitFixtureFile(t *testing.T, ctx context.Context, path string) {
	t.Helper()
	ticker := time.NewTicker(5 * time.Millisecond)
	defer ticker.Stop()
	for {
		if _, err := os.Stat(path); err == nil {
			return
		} else if !os.IsNotExist(err) {
			t.Fatal(err)
		}
		select {
		case <-ctx.Done():
			t.Fatalf("waiting for %s: %v", path, ctx.Err())
		case <-ticker.C:
		}
	}
}

const crewMCPFakeAdapter = `import json, os, sys, time, urllib.request, uuid

if '--version' in sys.argv:
    print('2.0.0')
    sys.exit(0)

def emit(value):
    print(json.dumps(dict(jsonrpc='2.0', **value)), flush=True)

def has_staged_skill(plugins):
    for plugin in plugins:
        if plugin.get('type') != 'local':
            continue
        path = os.path.join(plugin['path'], 'skills', 'sketch-fixture', 'SKILL.md')
        if os.path.isfile(path):
            with open(path, encoding='utf-8') as skill:
                if 'Draw a small reference sketch.' in skill.read():
                    return True
    return False

for line in sys.stdin:
    call = json.loads(line)
    method = call.get('method')
    params = call.get('params', {})
    if 'id' not in call:
        continue
    if method == 'initialize':
        reply = {'protocolVersion': 1, 'agentCapabilities': {'loadSession': True, 'mcpCapabilities': {'http': True}}}
    elif method in ('session/new', 'session/load'):
        session = params.get('sessionId') or str(uuid.uuid4())
        workspace = params['cwd']
        server = next(s for s in params['mcpServers'] if s['name'] == 'agentpack')
        options = params.get('_meta', {}).get('claudeCode', {}).get('options', {})
        if has_staged_skill(options.get('plugins', [])):
            open(os.path.join(workspace, 'skill-staged'), 'w').close()
        reply = {'sessionId': session}
    elif method == 'session/prompt':
        prompt = next(block['text'] for block in params['prompt'] if block['type'] == 'text')
        if prompt.startswith('[Owner follow-up, posted while you work]'):
            emit({'id': call['id'], 'result': {'stopReason': 'end_turn'}})
            continue
        trigger = json.loads(prompt.split('Respond to this triggering item:\n', 1)[1].splitlines()[0])
        text = trigger['body'].get('text', '')
        if text == 'Stop fixture':
            open(os.path.join(workspace, 'stop-started'), 'w').close()
            for control in sys.stdin:
                cancel = json.loads(control)
                if cancel.get('method') == 'session/cancel' and cancel['params']['sessionId'] == session:
                    emit({'id': call['id'], 'result': {'stopReason': 'cancelled'}})
                    open(os.path.join(workspace, 'stop-ack'), 'w').close()
                    break
            continue
        if trigger['kind'] == 'handoff':
            answer = 'Routed peer reply'
            emit({'method': 'session/update', 'params': {'sessionId': session, 'update': {'sessionUpdate': 'agent_message_chunk', 'content': {'type': 'text', 'text': answer}}}})
            emit({'id': call['id'], 'result': {'stopReason': 'end_turn'}})
            continue
        code = """
await tools.report_progress({text: ' Drawing   the sketch '});
await tools.post_update({text: 'The sketch is ready.'});
await tools.post_update({text: 'The sketch is ready.'});
const memory = await tools.remember({text: 'Keep reference sketches', kind: 'preference', scope: 'agent'});
const found = await tools.recall({query: 'reference sketches'});
if (memory.status !== 'active' || !found.memories.some(m => m.id === memory.id)) throw new Error('Memory was not recalled');
const forgot = await tools.forget({id: memory.id, reason: 'Replacing the sketch'});
if (forgot.status !== 'forget_requested') throw new Error('Forget was not requested');
const edit = await tools.update_charter({job: 'Draw sketches'});
if (!edit.updated || edit.rev !== 2) throw new Error('Charter was not updated');
try {
    await tools.start_build({project_key: 'fixture', objective: 'Draw a sketch', done_when: 'Sketch is drawn'});
    throw new Error('Build was allowed');
} catch (e) {
    if (!String(e).includes('set to Never')) throw e;
}
return 'crew tools finished';
"""
        save = text == 'Save skill fixture'
        if save:
            code = """
const skill = await tools.save_skill({name: 'sketch-fixture', description: 'Draw reference sketches', body: 'Draw a small reference sketch.'});
if (skill.status !== 'saved') throw new Error('Skill was not saved');
return 'crew tools finished';
"""
        ask = text == 'Question fixture'
        routing = text in ('Ask peer fixture', 'Handoff fixture')
        if ask:
            code = "return await tools.ask_owner({question: 'Which sketch should I draw?', options: ['First', 'Second']});"
        if routing:
            route = "tools.ask_agent({to:'peer', question:'Which sketch is ready?'})" if text == 'Ask peer fixture' else "tools.handoff({to:'peer', objective:'Draw a second sketch', done_when:'Sketch ready'})"
            code = "await " + route + "; return 'crew tools finished';"
            if text == 'Ask peer fixture':
                code = """
const brief = {project_key: 'fixture', objective: 'Draw a sketch', done_when: 'Sketch is drawn'};
const request = await tools.start_build(brief);
const duplicate = await tools.start_build(brief);
if (request.kind !== 'build_request' || request.body.state !== 'requested' || request.id !== duplicate.id) {
    throw new Error('Expected one Build request for approval');
}
""" + code
        args = {'name': 'execute', 'arguments': {'code': code}}
        if '_meta' in params:
            args['_meta'] = params['_meta']
        parsed = {'jsonrpc': '2.0', 'id': 42, 'method': 'tools/call', 'params': args}
        headers = {h['name']: h['value'] for h in server['headers']}
        headers.update({'Content-Type': 'application/json', 'Accept': 'application/json, text/event-stream'})
        request = urllib.request.Request(server['url'], json.dumps(parsed).encode(), headers, method='POST')
        try:
            with urllib.request.urlopen(request, timeout=8) as response:
                output = response.read().decode()
            succeeded = 'crew tools finished' in output
        except (OSError, ValueError):
            succeeded = False
        if text == 'Run the fake tool turn' and succeeded:
            open(os.path.join(workspace, 'steer-fixture'), 'w').close()
        deadline = time.monotonic() + 16
        while succeeded and text == 'Run the fake tool turn' and not os.path.exists(os.path.join(workspace, 'finish-fixture')) and time.monotonic() < deadline:
            time.sleep(0.005)
        if not ask:
            text = ('The skill was saved.' if save else 'The tools succeeded.') if succeeded else 'The tools failed.'
            emit({'method': 'session/update', 'params': {'sessionId': session, 'update': {'sessionUpdate': 'agent_message_chunk', 'content': {'type': 'text', 'text': text}}}})
        reply = {'stopReason': 'end_turn'}
    else:
        reply = {}
    emit({'id': call['id'], 'result': reply})
`
