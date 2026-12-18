package mcp

import (
	"bytes"
	"context"
	"crypto/sha256"
	"encoding/base64"
	"encoding/json"
	"errors"
	"fmt"
	"maps"
	"net/http"
	"os"
	"path/filepath"
	"regexp"
	"runtime"
	"slices"
	"strings"
	"testing"
	"testing/synctest"
	"time"

	"github.com/google/jsonschema-go/jsonschema"
	"github.com/modelcontextprotocol/go-sdk/mcp"
	"github.com/olegpustovit/agentpack/internal/acp"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state"
)

type recordingHost struct {
	fakeHost
	execs        []network.ExecRequest
	legacyOutput bool
	execDir      string
	start        func(string, network.CellToolStart) func(json.RawMessage, error)
	script       func(network.CellScriptUpdate)
}

func (h *recordingHost) Exec(ctx context.Context, _ string, in network.ExecRequest) (network.ExecResult, error) {
	h.execs = append(h.execs, in)
	if h.execDir != "" {
		return network.RunCommand(ctx, h.execDir, nil, in)
	}
	if h.legacyOutput {
		return network.ExecResult{Output: "ok"}, nil
	}
	return network.ExecResult{ExitCode: 0, Output: "ok", Stdout: "ok"}, nil
}

func (h *recordingHost) ServeAPI(w http.ResponseWriter, r *http.Request, node string) {
	if r.URL.Path == "/api/nodes" {
		_, _ = w.Write([]byte(`[{"id":"local"}]`))
		return
	}
	h.fakeHost.ServeAPI(w, r, node)
}

func (h *recordingHost) BeginCellTool(_ context.Context, chat string, in network.CellToolStart) func(json.RawMessage, error) {
	if h.start != nil {
		return h.start(chat, in)
	}
	return nil
}

func (h *recordingHost) LogCellScript(_ context.Context, _ string, update network.CellScriptUpdate) bool {
	if h.script == nil {
		return false
	}
	h.script(update)
	return true
}

func TestCatalogToolRowsAreBestEffort(t *testing.T) {
	m, h := testCodeServer(t)
	ctx := withChatActor(t, m, "chat-rows")
	for _, unavailable := range []bool{false, true} {
		var chat string
		var start network.CellToolStart
		var output json.RawMessage
		var toolErr error
		h.start = func(id string, in network.CellToolStart) func(json.RawMessage, error) {
			chat, start = id, in
			if unavailable {
				return nil
			}
			return func(out json.RawMessage, err error) { output, toolErr = out, err }
		}
		_, out, err := m.codeMode.handleExecute(ctx, m.codeCat, codeExecuteIn{
			Code: "// @exec: {\"yield_time_ms\":60000}\n" + `return (await tools.list_nodes({})).nodes[0].id;`,
		})
		if err != nil || out.Error != "" || out.Result != "local" {
			t.Fatalf("unavailable=%v: %+v, %v", unavailable, out, err)
		}
		if chat != "chat-rows" || out.CellID == "" || start.Cell != out.CellID || start.Title != "list_nodes" || string(start.Input) != "{}" {
			t.Fatalf("chat=%q start=%+v execute=%+v", chat, start, out)
		}
		if !unavailable && (!strings.Contains(string(output), `"id":"local"`) || toolErr != nil) {
			t.Fatalf("finish: %s %v", output, toolErr)
		}
	}
}

func (h *recordingHost) CallCodeMCPTool(_ context.Context, name string, input json.RawMessage) (json.RawMessage, error) {
	if name == "mcp__test__echo" {
		return input, nil
	}
	return nil, fmt.Errorf("unknown connected MCP tool")
}

func TestConnectedToolRows(t *testing.T) {
	m, h := testCodeServer(t)
	var start network.CellToolStart
	var output json.RawMessage
	var callErr error
	h.start = func(_ string, in network.CellToolStart) func(json.RawMessage, error) {
		start = in
		return func(out json.RawMessage, err error) { output, callErr = out, err }
	}
	ctx := withChatActor(t, m, "chat-connected")
	_, out, err := m.codeMode.handleExecute(ctx, m.codeCat, codeExecuteIn{
		Code: `return (await tools.mcp__test__echo({message:"ok"})).message;`,
	})
	if err != nil || out.Error != "" || out.Result != "ok" {
		t.Fatalf("execute: %+v, %v", out, err)
	}
	want := `{"message":"ok"}`
	if out.CellID == "" || start.Cell != out.CellID || start.Title != "mcp__test__echo" || string(start.Input) != want || string(output) != want || callErr != nil {
		t.Fatalf("cell=%s start=%+v finish=%s, %v", out.CellID, start, output, callErr)
	}
}

func TestExecPragmaParsing(t *testing.T) {
	limits, code := parseExecPragma("// @exec: {\"yield_time_ms\":500,\"max_output_tokens\":99}\nreturn 1")
	if limits.YieldMS != 500 || limits.MaxOutputTokens != 99 || strings.Contains(code, "@exec") {
		t.Fatal(limits, code)
	}
}

func TestToolCatalogMatchesList(t *testing.T) {
	m := testServer(t)
	for _, pair := range []struct {
		name string
		srv  *mcp.Server
		cat  *catalog
	}{
		{"std", m.stdMCP, m.stdCat},
		{"code", m.codeMCP, m.codeCat},
	} {
		t.Run(pair.name, func(t *testing.T) {
			ct, st := mcp.NewInMemoryTransports()
			_, err := pair.srv.Connect(t.Context(), st, nil)
			if err != nil {
				t.Fatal(err)
			}
			client := mcp.NewClient(&mcp.Implementation{Name: "t", Version: "1"}, nil)
			sess, err := client.Connect(t.Context(), ct, nil)
			if err != nil {
				t.Fatal(err)
			}
			defer sess.Close()
			listed, err := sess.ListTools(t.Context(), nil)
			if err != nil {
				t.Fatal(err)
			}
			names := map[string]bool{}
			for _, tool := range listed.Tools {
				names[tool.Name] = true
				if tool.Name == "save_project_package" && (!tool.Annotations.IdempotentHint || tool.Annotations.ReadOnlyHint || tool.Annotations.DestructiveHint == nil || *tool.Annotations.DestructiveHint) {
					t.Fatalf("save annotations: %+v", tool.Annotations)
				}
				if tool.Name == "list_project_artifacts" && !tool.Annotations.ReadOnlyHint {
					t.Fatalf("list annotations: %+v", tool.Annotations)
				}

				// Only execute skips Claude Code's tool search.
				if loaded := tool.Meta["anthropic/alwaysLoad"] == true; loaded != (tool.Name == "execute") {
					t.Fatalf("%s alwaysLoad=%v", tool.Name, loaded)
				}
			}
			for _, tool := range []string{"list_apps", "define_app", "start_app", "read_app_logs"} {
				if !strings.Contains(sess.InitializeResult().Instructions, tool) {
					t.Fatalf("missing %s from app guidance", tool)
				}
			}
			if hasGuide := strings.Contains(sess.InitializeResult().Instructions, "tools.sh("); hasGuide != (pair.name == "code") {
				t.Fatalf("instructions: %q", sess.InitializeResult().Instructions)
			}
			if pair.name == "code" {
				// Code mode lists only its own tools; every other tool is reached from scripts.
				if !maps.Equal(names, map[string]bool{"execute": true, "wait_cell": true, "tool_search": true}) || len(pair.cat.entries) != len(m.stdCat.entries)+3 {
					t.Fatalf("code tools/list %v, catalog %d", names, len(pair.cat.entries))
				}
				return
			}
			want := map[string]bool{}
			for _, entry := range pair.cat.entries {
				if !isAppTool(entry.name) {
					want[entry.name] = true
				}
			}
			if !maps.Equal(names, want) {
				t.Fatalf("tools/list = %v, want %v", names, want)
			}
		})
	}
}

func TestSchemaToTSRenderer(t *testing.T) {
	for _, row := range []struct {
		raw  string
		want string
	}{
		{`{"type":"object","properties":{"x":{"type":"string"}},"required":["x"]}`, "x: string"},
		{`{"type":"string","enum":["a","b"]}`, `"a" | "b"`},
		{`{"type":"array","items":{"type":"integer"}}`, "number[]"},
	} {
		var schema jsonschema.Schema
		_ = json.Unmarshal([]byte(row.raw), &schema)
		body, _ := renderTSType(&schema, 0)
		if !strings.Contains(body, row.want) {
			t.Fatalf("%q got %q", row.raw, body)
		}
	}
}

func testCodeServer(t testing.TB) (*Server, *recordingHost) {
	t.Helper()
	h := &recordingHost{}
	store, err := state.Open(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	m, err := New(store, t.TempDir(), testOrigin, h)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() {
		m.codeMode.mu.Lock()
		cells := make([]*codeCell, 0, len(m.codeMode.cells))
		for _, cell := range m.codeMode.cells {
			cells = append(cells, cell)
			cell.cancel()
		}
		m.codeMode.mu.Unlock()
		for _, cell := range cells {
			<-cell.done
			cell.mu.Lock()
			if cell.expiry != nil {
				cell.expiry.Stop()
			}
			cell.mu.Unlock()
		}
		store.Close()
	})
	return m, h
}

func withChatActor(t *testing.T, m *Server, chat string) context.Context {
	t.Helper()
	if _, err := m.store.DB.ExecContext(t.Context(), "INSERT INTO sessions(id, tools) VALUES (?, 1)", chat); err != nil {
		t.Fatal(err)
	}
	// Race instrumentation can make the first WASM compilation take several seconds.
	ctx, cancel := context.WithTimeout(t.Context(), codeDefaultYield)
	t.Cleanup(cancel)
	return session.WithActor(ctx, session.Actor{Chat: chat, Agent: "claude", User: "owner@example.com"})
}

func TestNestedToolCallSurvivesYield(t *testing.T) {
	m, h := testCodeServer(t)
	var updates []network.CellScriptUpdate
	h.script = func(update network.CellScriptUpdate) { updates = append(updates, update) }
	var nested network.CellToolStart
	h.start = func(_ string, in network.CellToolStart) func(json.RawMessage, error) {
		nested = in
		return nil
	}
	release := make(chan struct{})
	m.codeCat.add(toolCatalogEntry{
		name: "echo", description: "echo", call: func(ctx context.Context, input json.RawMessage) (json.RawMessage, error) {
			actor, ok := session.ActorFrom(ctx)
			if !ok || actor.Chat != "chat-1" || actor.User != "owner@example.com" {
				return nil, fmt.Errorf("wrong actor: %+v", actor)
			}
			select {
			case <-ctx.Done():
				return nil, ctx.Err()
			case <-release:
				return input, nil
			}
		},
	})
	ctx := withChatActor(t, m, "chat-1")
	callCtx, cancel := context.WithCancel(ctx)
	defer cancel()
	code := "// @exec: {\"yield_time_ms\":60000}\n" + `const response = tools.echo({x:1}); text('before'); yield_control(); const result = await response; text('after'); return result.x;`
	reply, first, err := m.codeMode.handleExecute(callCtx, m.codeCat, codeExecuteIn{Code: code})
	if err != nil || !first.Running || first.CellID == "" || first.Output != "before" || !strings.Contains(first.Message, "wait_cell") {
		t.Fatalf("execute: %+v, %v", first, err)
	}
	if reply.StructuredContent != nil || reply.Meta != nil {
		t.Fatalf("execute added transcript fields to its MCP response: %+v", reply)
	}
	cancel()
	close(release)
	_, last, err := m.codeMode.handleWait(ctx, codeWaitIn{CellID: first.CellID})
	if err != nil || last.Running || last.Error != "" || last.Result != float64(1) || last.Output != "after" {
		t.Fatalf("execute: %+v; wait: %+v, %v", first, last, err)
	}
	if nested.Cell != acp.ScriptCallPrefix+first.CellID || nested.Title != "echo" {
		t.Fatalf("nested: %+v", nested)
	}
	if len(updates) != 3 || updates[0].CellID != first.CellID || updates[0].Code == nil || *updates[0].Code != code {
		t.Fatalf("script updates: %+v", updates)
	}
	for i, want := range []codeExecuteOut{first, last} {
		var got codeExecuteOut
		update := updates[i+1]
		if err := json.Unmarshal(update.Result, &got); err != nil || update.CellID != first.CellID ||
			got.CellID != first.CellID || got.Running != want.Running || got.Output != want.Output || got.Result != want.Result {
			t.Fatalf("script update %d: %+v, %v", i, got, err)
		}
	}
	// A caller whose client gave up before the answer arrived gets the same final result again.
	if _, again, err := m.codeMode.handleWait(ctx, codeWaitIn{CellID: first.CellID}); err != nil || again.Result != last.Result || again.Output != "after" {
		t.Fatalf("wait after the final result: %+v, %v", again, err)
	}
}

func TestNestedToolCallsOverlap(t *testing.T) {
	m, _ := testCodeServer(t)
	ctx := withChatActor(t, m, "chat-parallel")
	entered := make(chan string, 2)
	release := make(chan struct{})
	m.codeCat.add(toolCatalogEntry{
		name: "echo", call: func(ctx context.Context, input json.RawMessage) (json.RawMessage, error) {
			entered <- string(input)
			select {
			case <-ctx.Done():
				return nil, ctx.Err()
			case <-release:
				return input, nil
			}
		},
	})
	_, first, err := m.codeMode.handleExecute(ctx, m.codeCat, codeExecuteIn{
		Code: `const both = Promise.all([tools.echo(1), tools.echo(2)]); yield_control(); const [a, b] = await both; return a + b;`,
	})
	if err != nil || !first.Running {
		t.Fatalf("execute: %+v, %v", first, err)
	}
	seen := map[string]bool{}
	for range 2 {
		select {
		case input := <-entered:
			seen[input] = true
		case <-ctx.Done():
			t.Fatal("calls did not overlap")
		}
	}
	close(release)
	_, last, err := m.codeMode.handleWait(ctx, codeWaitIn{CellID: first.CellID})
	if err != nil || last.Result != float64(3) || !seen["1"] || !seen["2"] {
		t.Fatalf("inputs=%v, wait=%+v, err=%v", seen, last, err)
	}
}

func TestTerminateStopsCell(t *testing.T) {
	m, _ := testCodeServer(t)
	ctx := withChatActor(t, m, "chat-term")
	_, first, err := m.codeMode.handleExecute(ctx, m.codeCat, codeExecuteIn{
		Code: `notify("loop entered"); while(true){}`,
	})
	if err != nil || !first.Running || first.Output != "loop entered" {
		t.Fatalf("execute: %+v, %v", first, err)
	}
	_, out, err := m.codeMode.handleWait(ctx, codeWaitIn{CellID: first.CellID, Terminate: true})
	if err != nil || out.Running || out.Error != "Stopped by wait_cell terminate" {
		t.Fatalf("terminate: %+v, %v", out, err)
	}
}

func TestWaitCellRejectsOtherChats(t *testing.T) {
	m, _ := testCodeServer(t)
	owner := withChatActor(t, m, "owner")
	_, first, err := m.codeMode.handleExecute(owner, m.codeCat, codeExecuteIn{
		Code: `yield_control(); await new Promise(() => {});`,
	})
	if err != nil || !first.Running {
		t.Fatalf("execute: %+v, %v", first, err)
	}
	other := withChatActor(t, m, "other")
	for _, terminate := range []bool{false, true} {
		if _, _, err := m.codeMode.handleWait(other, codeWaitIn{CellID: first.CellID, Terminate: terminate}); !errors.Is(err, errUnknownCell) {
			t.Fatalf("foreign wait (terminate=%t): %v", terminate, err)
		}
	}
	_, last, err := m.codeMode.handleWait(owner, codeWaitIn{CellID: first.CellID, Terminate: true})
	if err != nil || last.Error != "Stopped by wait_cell terminate" {
		t.Fatalf("owner wait: %+v, %v", last, err)
	}
}

func TestYieldedCellsStillCountAgainstChatLimit(t *testing.T) {
	m, _ := testCodeServer(t)
	ctx := withChatActor(t, m, "chat-limit")
	type response struct {
		out codeExecuteOut
		err error
	}
	results := make(chan response, codeMaxCellsPerChat+1)
	for range cap(results) {
		go func() {
			_, out, err := m.codeMode.handleExecute(ctx, m.codeCat, codeExecuteIn{
				Code: `yield_control(); await new Promise(() => {});`,
			})
			results <- response{out, err}
		}()
	}
	var running []string
	for range cap(results) {
		result := <-results
		if result.err != nil {
			if result.err.Error() != "at most 4 running cells per chat" {
				t.Fatal(result.err)
			}
			continue
		}
		if !result.out.Running {
			t.Fatal(result.out)
		}
		running = append(running, result.out.CellID)
	}
	if len(running) != codeMaxCellsPerChat {
		t.Fatalf("running: %v", running)
	}
	if _, _, err := m.codeMode.handleWait(ctx, codeWaitIn{CellID: running[0], Terminate: true}); err != nil {
		t.Fatal(err)
	}
	_, out, err := m.codeMode.handleExecute(ctx, m.codeCat, codeExecuteIn{Code: `return "available";`})
	if err != nil || out.Result != "available" {
		t.Fatalf("after freeing a slot: %+v, %v", out, err)
	}
}

func TestUnclaimedCodeCellExpires(t *testing.T) {
	home := t.TempDir()
	synctest.Test(t, func(t *testing.T) {
		engine := newCodeEngine(&Server{home: home})
		ctx, cancel := context.WithTimeout(t.Context(), codeMaxCellLife)
		defer cancel()
		cell := &codeCell{e: engine, id: "expires", chat: "chat", ctx: ctx, cancel: cancel, done: make(chan struct{})}
		if err := engine.reserveCell(cell); err != nil {
			t.Fatal(err)
		}
		retained := func() bool {
			engine.mu.Lock()
			defer engine.mu.Unlock()
			return engine.cells[cell.id] == cell
		}
		go cell.start(newCatalog(), `return "unclaimed";`)
		<-cell.done
		<-time.After(codeCellRetention - time.Second)
		synctest.Wait()
		if !retained() {
			t.Fatal("cell expired early")
		}
		<-time.After(time.Second)
		synctest.Wait()
		if retained() {
			t.Fatal("cell retained past expiration")
		}
	})
}

func TestCodeCellTimersAndExit(t *testing.T) {
	m, _ := testCodeServer(t)
	ctx := withChatActor(t, m, "chat-timers")
	_, out, err := m.codeMode.handleExecute(ctx, m.codeCat, codeExecuteIn{
		Code: `clearTimeout(setTimeout(() => text("cancelled"), 0));
			clearTimeout({});
			await new Promise(resolve => setTimeout(resolve, 0));
			text("before");
			try { exit(); } catch (_) { text("caught"); }
			text("after");`,
	})
	if err != nil || out.Error != "" || out.Running || out.Output != "before" || out.Result != nil {
		t.Fatalf("exit: %+v, %v", out, err)
	}
}

func TestCodeErrorLine(t *testing.T) {
	m, h := testCodeServer(t)
	ctx := withChatActor(t, m, "chat-error")
	var recorded codeExecuteOut
	h.script = func(update network.CellScriptUpdate) {
		if update.Result != nil {
			if err := json.Unmarshal(update.Result, &recorded); err != nil {
				t.Errorf("recorded script result: %v", err)
			}
		}
	}
	for _, tc := range []struct {
		code, message string
		line          int
	}{
		{"// @exec: {}\nawait Promise.resolve();\nthrow new Error('test');", "test", 3},
		{"text('a');\nconst = ;", "SyntaxError", 2},
		{"await new Promise(() => setTimeout(() => {\nthrow new Error('timer');\n}, 0));", "timer", 2},
	} {
		_, out, err := m.codeMode.handleExecute(ctx, m.codeCat, codeExecuteIn{Code: tc.code})
		if err != nil || !strings.Contains(out.Error, tc.message) || out.Line != tc.line {
			t.Fatalf("got %+v, %v, want %q at line %d", out, err, tc.message, tc.line)
		}
		if recorded.CellID != out.CellID || recorded.Error != out.Error || recorded.Line != out.Line || recorded.Running {
			t.Fatalf("recorded failed script: %+v, execute returned %+v", recorded, out)
		}
	}
}

func TestCodeOutputBudgetRefreshesAfterYield(t *testing.T) {
	m, _ := testCodeServer(t)
	ctx := withChatActor(t, m, "chat-output")
	_, first, err := m.codeMode.handleExecute(ctx, m.codeCat, codeExecuteIn{
		Code: "// @exec: {\"max_output_tokens\":8}\ntext('é'.repeat(30)); yield_control(); text('second'); return 42;",
	})
	if err != nil || !first.Running || first.Output != "ééééééé[… 46 bytes cut]" || !first.Truncated {
		t.Fatalf("execute: %+v, %v", first, err)
	}
	_, last, err := m.codeMode.handleWait(ctx, codeWaitIn{CellID: first.CellID})
	if err != nil || last.Output != "second" || last.Truncated || last.Result != float64(42) {
		t.Fatalf("wait: %+v, %v", last, err)
	}
}

func TestOutputTruncationMarked(t *testing.T) {
	m, _ := testCodeServer(t)
	ctx := withChatActor(t, m, "chat-trunc")
	blob := strings.Repeat("x", codeOutputBudget+10)
	_, out, err := m.codeMode.handleExecute(ctx, m.codeCat, codeExecuteIn{Code: `text(` + jsonString(blob) + `); return 1;`})
	if err != nil || !out.Truncated || len(out.Output)+out.resultBytes > codeOutputBudget || !strings.HasSuffix(out.Output, " bytes cut]") {
		t.Fatalf("truncated=%v len=%d err=%v", out.Truncated, len(out.Output), err)
	}
}

func TestCodeErrorSharesOutputBudget(t *testing.T) {
	cell := &codeCell{}
	cell.appendOutput("some output")
	out := cellError(strings.Repeat("€", codeOutputBudget), "")
	cell.takeOutput(&out, 8)
	if len(out.Error)+len(out.Output) > 32 || !out.Truncated || !strings.HasSuffix(out.Cut, " bytes cut]") {
		t.Fatalf("error and output must fit the shared budget: %+v", out)
	}
	if out.Error != strings.Repeat("€", 10) {
		t.Fatalf("error truncated mid-character: %q", out.Error)
	}
}

func jsonString(s string) string {
	data, _ := json.Marshal(s)
	return string(data)
}

func TestExecuteCannotCallItself(t *testing.T) {
	m, _ := testCodeServer(t)
	ctx := withChatActor(t, m, "chat-self")
	_, out, err := m.codeMode.handleExecute(ctx, m.codeCat, codeExecuteIn{Code: `return tools.execute({code:"return 1"})`})
	if err != nil {
		t.Fatal(err)
	}
	if out.Error == "" {
		t.Fatal("expected missing tool error", out)
	}
}

func TestUnknownToolThrows(t *testing.T) {
	m, _ := testCodeServer(t)
	ctx := withChatActor(t, m, "chat-unknown")
	_, out, err := m.codeMode.handleExecute(ctx, m.codeCat, codeExecuteIn{Code: `try { return await tools.no_such_tool({}); } catch (e) { return e.name; }`})
	if err != nil {
		t.Fatal(err)
	}
	if out.Error != "" || out.Result != "TypeError" {
		t.Fatal(out)
	}
}

func TestRemovedGlobalsAbsent(t *testing.T) {
	m, _ := testCodeServer(t)
	ctx := withChatActor(t, m, "chat-globals")
	_, out, err := m.codeMode.handleExecute(ctx, m.codeCat, codeExecuteIn{Code: `return [typeof fetch, typeof console, typeof require, typeof setInterval, typeof tools.wait, typeof tools.wait_cell, typeof __cell_start].join(",");`})
	if err != nil {
		t.Fatal(err)
	}
	if out.Result != "undefined,undefined,undefined,undefined,function,undefined,undefined" {
		t.Fatalf("result=%v err=%s", out.Result, out.Error)
	}
}

func TestToolsShPassesCellID(t *testing.T) {
	m, h := testCodeServer(t)
	ctx := withChatActor(t, m, "chat-sh")
	_, out, err := m.codeMode.handleExecute(ctx, m.codeCat, codeExecuteIn{Code: `return await tools.sh("echo hi");`})
	// The combined output is not repeated beside stdout and stderr.
	if result, _ := out.Result.(map[string]any); err != nil || out.Error != "" || result["stdout"] != "ok" || result["output"] != nil {
		t.Fatalf("%+v %v", out, err)
	}
	if len(h.execs) != 1 || h.execs[0].Cell == "" {
		t.Fatalf("execs=%v", h.execs)
	}
}

func TestToolsShPDFUploadNeedsCompleteOutput(t *testing.T) {
	if runtime.GOOS != "linux" && runtime.GOOS != "darwin" {
		t.Skip("fixture uses Unix shell commands")
	}
	m, h := testCodeServer(t)
	h.execDir = t.TempDir()
	// This generated LibreOffice PDF can be padded before startxref without moving any objects.
	pdf, err := os.ReadFile("testdata/shell-capture.pdf")
	if err != nil {
		t.Fatal(err)
	}
	trailer := bytes.LastIndex(pdf, []byte("startxref"))
	if trailer < 0 {
		t.Fatal("PDF has no startxref")
	}
	// One complete base64 group past the 1 MiB shell output cap.
	const size = (768 << 10) + 3
	padded := make([]byte, 0, size)
	padded = append(padded, pdf[:trailer]...)
	padded = append(padded, bytes.Repeat([]byte("\n"), size-len(pdf))...)
	padded = append(padded, pdf[trailer:]...)
	if err := os.WriteFile(filepath.Join(h.execDir, "proof.pdf"), padded, 0600); err != nil {
		t.Fatal(err)
	}
	m.codeCat.add(toolCatalogEntry{
		name: "upload", call: func(_ context.Context, raw json.RawMessage) (json.RawMessage, error) {
			var in struct {
				ContentBase64 string `json:"content_base64"`
			}
			if err := json.Unmarshal(raw, &in); err != nil {
				return nil, err
			}
			data, err := base64.StdEncoding.DecodeString(in.ContentBase64)
			if err != nil {
				return nil, err
			}
			return json.Marshal(fmt.Sprintf("%x", sha256.Sum256(data)))
		},
	})
	// Waiting for a yielded cell can outlive the execute request.
	ctx, cancel := context.WithTimeout(context.WithoutCancel(withChatActor(t, m, "chat-pdf")), 15*time.Second)
	defer cancel()
	_, out, err := m.codeMode.handleExecute(ctx, m.codeCat, codeExecuteIn{Code: `
		const cmd = "base64 < proof.pdf | tr -d '\\n'";
		const tail = await tools.sh(cmd);
		if (!tail.truncated || !tail.warning.includes("1048576 bytes")) throw new Error("missing limit");
		try {
			await tools.sh({cmd, require_complete_output: true});
			throw new Error("incomplete output was accepted");
		} catch (e) {
			if (!e.message.includes("1048576 bytes")) throw e;
		}
		yield_control();
		const parts = [];
		for (let i = 0; i < 2; i++) {
			const chunk = await tools.sh({
				cmd: "dd if=proof.pdf bs=600000 skip=" + i + " count=1 2>/dev/null | base64 | tr -d '\\n'",
				require_complete_output: true,
			});
			if (chunk.exit_code !== 0 || chunk.truncated) throw new Error("failed chunk " + i);
			parts.push(chunk.stdout);
		}
		return await tools.upload({content_base64: parts.join("")});
	`})
	for err == nil && out.Running {
		_, out, err = m.codeMode.handleWait(ctx, codeWaitIn{CellID: out.CellID})
	}
	if want := fmt.Sprintf("%x", sha256.Sum256(padded)); err != nil || out.Error != "" || out.Result != want {
		t.Fatalf("result=%v error=%q err=%v, want hash %s", out.Result, out.Error, err, want)
	}
}

func TestFileToolsReachTheWorkerAsFileOps(t *testing.T) {
	m, h := testCodeServer(t)
	ctx := withChatActor(t, m, "chat-files")
	_, out, err := m.codeMode.handleExecute(ctx, m.codeCat, codeExecuteIn{Code: `
		const text = await tools.read("go.mod");
		await tools.edit({file_path: "a.go", old_string: "x", new_string: "y", node: "peer"});
		await tools.apply_patch("*** Begin Patch\n*** End Patch");
		return text;`})
	if err != nil || out.Error != "" || out.Result != "ok" || len(h.execs) != 3 {
		t.Fatalf("out=%+v err=%v execs=%+v", out, err, h.execs)
	}
	read, edit, patch := h.execs[0], h.execs[1], h.execs[2]
	if read.File == nil || *read.File != (network.FileOp{Op: "read", Path: "go.mod"}) || read.Cmd != "read go.mod" || read.Cell == "" {
		t.Fatalf("read = %+v", read)
	}
	// Claude's argument names reach the same operation, and node routes it like sh.
	if edit.File == nil || *edit.File != (network.FileOp{Op: "edit", Path: "a.go", Old: "x", New: "y"}) || edit.Node != "peer" {
		t.Fatalf("edit = %+v", edit)
	}
	if patch.File == nil || patch.File.Op != "patch" || patch.File.Patch != "*** Begin Patch\n*** End Patch" {
		t.Fatalf("patch = %+v", patch)
	}
	_, out, _ = m.codeMode.handleExecute(ctx, m.codeCat, codeExecuteIn{Code: `return await tools.edit({path: "a.go", before: "x"});`})
	if !strings.Contains(out.Error, "unknown field") || len(h.execs) != 3 {
		t.Fatalf("misnamed field: %+v", out)
	}
}

func TestOversizedExecuteAndPatchAreRejectedBeforeDispatch(t *testing.T) {
	ctx := session.WithActor(t.Context(), session.Actor{Chat: "chat-large-input"})
	// These calls must return before creating a cell or invoking its host.
	engine := &codeEngine{}
	input := strings.Repeat("x", codeSourceLimit+1)
	_, _, err := engine.handleExecute(ctx, nil, codeExecuteIn{Code: input})
	if err == nil || !strings.Contains(err.Error(), "smaller chunks") {
		t.Fatalf("execute rejection: %v", err)
	}
	cell := &codeCell{e: engine}
	data, err := json.Marshal(codeFileInput{Input: input})
	if err != nil {
		t.Fatal(err)
	}
	_, err = cell.callFile("patch")(ctx, data)
	if err == nil || !strings.Contains(err.Error(), "apply_patch input exceeds 128 KiB") || !strings.Contains(err.Error(), "smaller chunks") {
		t.Fatalf("patch rejection: %v", err)
	}
}

func TestToolsShInvalidInputLogsFailureBeforeDispatch(t *testing.T) {
	m, h := testCodeServer(t)
	ctx := withChatActor(t, m, "chat-sh-invalid")
	var start network.CellToolStart
	var failure error
	h.start = func(_ string, in network.CellToolStart) func(json.RawMessage, error) {
		start = in
		return func(_ json.RawMessage, err error) { failure = err }
	}
	_, out, err := m.codeMode.handleExecute(ctx, m.codeCat, codeExecuteIn{Code: `return await tools.sh(42);`})
	if err != nil || len(h.execs) != 0 || !strings.Contains(out.Error, "cannot unmarshal") ||
		out.CellID == "" || start.Cell != out.CellID || start.Title != "sh" || string(start.Input) != "42" || failure == nil {
		t.Fatalf("out=%+v err=%v start=%+v failure=%v execs=%v", out, err, start, failure, h.execs)
	}
}

func TestToolsShSharesPendingLimit(t *testing.T) {
	m, _ := testCodeServer(t)
	m.codeCat.add(toolCatalogEntry{
		name: "echo", call: func(_ context.Context, data json.RawMessage) (json.RawMessage, error) {
			return data, nil
		},
	})
	ctx := withChatActor(t, m, "chat-pending")
	_, out, err := m.codeMode.handleExecute(ctx, m.codeCat, codeExecuteIn{
		Code: fmt.Sprintf(`
			const shell = tools.sh("echo hi");
			for (let i = 1; i < %d; i++) tools.echo(i);
			let limited = 0;
			for (const call of [() => tools.echo(0), () => tools.sh("echo more")]) {
				try { call(); } catch (e) { if (e.message === "too many pending tool calls") limited++; }
			}
			return (await shell).exit_code === 0 && limited === 2;
		`, codeMaxPendingCalls),
	})
	if err != nil || out.Error != "" || out.Result != true {
		t.Fatalf("pending limit: %+v, %v", out, err)
	}
}

func TestWaitCellOverMCP(t *testing.T) {
	m, _ := testCodeServer(t)
	ctx := withChatActor(t, m, "chat-mcp")
	ct, st := mcp.NewInMemoryTransports()
	if _, err := m.codeMCP.Connect(ctx, st, nil); err != nil {
		t.Fatal(err)
	}
	client := mcp.NewClient(&mcp.Implementation{Name: "test", Version: "1"}, nil)
	sess, err := client.Connect(ctx, ct, nil)
	if err != nil {
		t.Fatal(err)
	}
	defer sess.Close()
	call := func(name string, args map[string]any) string {
		t.Helper()
		res, err := sess.CallTool(ctx, &mcp.CallToolParams{Name: name, Arguments: args})
		if err != nil || res.IsError || res.StructuredContent != nil || len(res.Content) != 1 {
			t.Fatalf("%s: %+v, %v", name, res, err)
		}
		return res.Content[0].(*mcp.TextContent).Text
	}
	first := call("execute", map[string]any{
		"code": `text("first"); yield_control(); text("abcdefghijklmnop"); return "ok";`,
	})
	match := regexp.MustCompile(`^first\nScript running for \d+s with cell ID ([0-9a-f]+)\. Call wait_cell with this cell_id\.$`).FindStringSubmatch(first)
	if match == nil {
		t.Fatalf("execute: %q", first)
	}
	if last := call("wait_cell", map[string]any{"cell_id": match[1], "max_output_tokens": 1}); last != "[… 16 bytes cut]\nok" {
		t.Fatalf("wait_cell: %q", last)
	}
}

func TestCodeModeEngineSelection(t *testing.T) {
	store, err := state.Open(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	defer store.Close()
	for _, value := range []string{"", "shipping", "quickjs-ng", "typo"} {
		t.Setenv("AGENTPACK_CODEMODE_ENGINE", value)
		m, err := New(store, t.TempDir(), testOrigin, &recordingHost{})
		if value == "typo" {
			if err == nil || !strings.Contains(err.Error(), "AGENTPACK_CODEMODE_ENGINE") {
				t.Fatalf("invalid engine: %v", err)
			}
			continue
		}
		if err != nil {
			t.Fatal(err)
		}
		options := m.codeMode.runtimeOptions(t.Context())
		if options.QuickJSNG != (value == "quickjs-ng") || !options.CacheExportedFunctions {
			t.Fatalf("engine selection %q: candidate=%t, reuse=%t", value, options.QuickJSNG, options.CacheExportedFunctions)
		}
	}
}

func TestConcurrentCodeCellsKeepGuestAndToolsSeparate(t *testing.T) {
	m, _ := testCodeServer(t)
	ctxA := withChatActor(t, m, "cell-a")
	ctxB := withChatActor(t, m, "cell-b")
	reached := make(chan string, 2)
	release := make(chan struct{})
	cat := newCatalog()
	cat.add(toolCatalogEntry{name: "echo", call: func(ctx context.Context, data json.RawMessage) (json.RawMessage, error) {
		actor, _ := session.ActorFrom(ctx)
		reached <- actor.Chat
		select {
		case <-release:
			return data, nil
		case <-ctx.Done():
			return nil, ctx.Err()
		}
	}})
	type result struct {
		chat string
		out  codeExecuteOut
	}
	results := make(chan result, 2)
	for _, ctx := range []context.Context{ctxA, ctxB} {
		actor, _ := session.ActorFrom(ctx)
		go func() {
			cell := &codeCell{e: m.codeMode, chat: actor.Chat, ctx: ctx}
			script := fmt.Sprintf("globalThis.cellMarker = %q; const value = await tools.echo(cellMarker); return [cellMarker, value];", actor.Chat)
			results <- result{actor.Chat, cell.run(cat, script)}
		}()
	}
	seen := make(map[string]bool)
	for range 2 {
		select {
		case chat := <-reached:
			seen[chat] = true
		case <-ctxA.Done():
			t.Fatal("both cells did not reach their tool calls")
		}
	}
	close(release)
	if !seen["cell-a"] || !seen["cell-b"] {
		t.Fatalf("tool actors = %v", seen)
	}
	for range 2 {
		select {
		case got := <-results:
			values, ok := got.out.Result.([]any)
			if got.out.Error != "" || !ok || !slices.Equal(values, []any{got.chat, got.chat}) {
				t.Fatalf("cell %s: %+v", got.chat, got.out)
			}
		case <-ctxA.Done():
			t.Fatal("cells did not finish")
		}
	}
	fresh := &codeCell{e: m.codeMode, chat: "cell-a", ctx: ctxA}
	if out := fresh.run(cat, "return typeof cellMarker;"); out.Error != "" || out.Result != "undefined" {
		t.Fatalf("fresh cell inherited guest state: %+v", out)
	}
}

const codeTouchNearCap = `
	const bytes = new Uint8Array(62 * 1024 * 1024);
	for (let i = 0; i < bytes.length; i += 4096) bytes[i] = 1;
	return bytes.byteLength;
`

const codeExceedCap = `
	const a = new Uint8Array(33 * 1024 * 1024);
	const b = new Uint8Array(33 * 1024 * 1024);
	return a.byteLength + b.byteLength;
`

func TestCodeCellHardMemoryLimit(t *testing.T) {
	m, _ := testCodeServer(t)
	ctx := withChatActor(t, m, "chat-memory")
	_, out, err := m.codeMode.handleExecute(ctx, m.codeCat, codeExecuteIn{
		Code: `return new Uint8Array(60 * 1024 * 1024).byteLength;`,
	})
	if err != nil || out.Error != "" || out.Result != float64(60<<20) {
		t.Fatalf("allocation below cap: %+v, %v", out, err)
	}
	_, out, err = m.codeMode.handleExecute(ctx, m.codeCat, codeExecuteIn{Code: codeTouchNearCap})
	if err != nil || out.Error != "" || out.Result != float64(62<<20) {
		t.Fatalf("touched allocation below cap: %+v, %v", out, err)
	}
	_, out, err = m.codeMode.handleExecute(ctx, m.codeCat, codeExecuteIn{Code: codeExceedCap})
	if err != nil || !strings.Contains(out.Error, "memory") || out.Result != nil {
		t.Fatalf("memory cap: %+v, %v", out, err)
	}
	_, out, err = m.codeMode.handleExecute(ctx, m.codeCat, codeExecuteIn{Code: `return "healthy";`})
	if err != nil || out.Result != "healthy" {
		t.Fatalf("new cell after OOM: %+v, %v", out, err)
	}
}

func TestCodeModeSandboxGlobals(t *testing.T) {
	m, _ := testCodeServer(t)
	ctx := withChatActor(t, m, "chat-helpers")
	res, out, err := m.codeMode.handleExecute(ctx, m.codeCat, codeExecuteIn{Code: `
		store("hello\0world", 42);
		store("hello", 24);
		image({image_url: "data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7"});
		const available = ALL_TOOLS.some(tool => tool.name === "sh")
			&& !ALL_TOOLS.some(tool => tool.name === "execute")
			&& ALL_TOOLS.length === Object.keys(tools).length;
		let blocked = false;
		try { await import("qjs:std"); } catch { blocked = true; }
		return available && blocked && load("hello\0world") === 42;
	`})
	if err != nil || out.Result != true || res == nil || len(res.Content) != 2 {
		t.Fatalf("helpers: %+v, %+v, %v", res, out, err)
	}
	image, ok := res.Content[1].(*mcp.ImageContent)
	if !ok || image.MIMEType != "image/gif" {
		t.Fatalf("unexpected image: %+v", res.Content[1])
	}
	_, out, err = m.codeMode.handleExecute(ctx, m.codeCat, codeExecuteIn{Code: `
		let bounded = false;
		try { store("oversized", "x".repeat(65536)); } catch (e) { bounded = e.message.includes("limit"); }
		return bounded && load("hello") === 24;
	`})
	if err != nil || out.Result != true {
		t.Fatalf("chat store: %+v, %v", out, err)
	}
}

func TestOversizedCodeResultIsCut(t *testing.T) {
	m, _ := testCodeServer(t)
	ctx := withChatActor(t, m, "chat-result")
	_, out, err := m.codeMode.handleExecute(ctx, m.codeCat, codeExecuteIn{
		Code: `text("complete"); return "é".repeat(22000);`,
	})
	if err != nil || !out.Truncated || out.Result != nil || out.Output != "complete[… 44002 bytes cut]" {
		t.Fatalf("code result: %+v, %v", out, err)
	}
}

func TestCodeToolSearchShellTypes(t *testing.T) {
	m, _ := testCodeServer(t)
	m.codeCat.add(toolCatalogEntry{name: "mcp__test__sh_history", description: "Read shell history."})
	_, out, err := m.codeMode.handleSearch(t.Context(), m.codeCat, codeSearchIn{Query: "tools.sh", Limit: 1})
	for _, want := range []string{"declare function sh(input: string | {", "cmd: string;", "node?: string;", "Promise<{", "exit_code: number;", "stdout: string;", "stderr: string;"} {
		if err != nil || !strings.Contains(out.Declarations, want) {
			t.Fatalf("want %q in %q, err=%v", want, out.Declarations, err)
		}
	}
	large := &jsonschema.Schema{
		Type: "object", Properties: map[string]*jsonschema.Schema{
			"result": {Type: "string", Description: strings.Repeat("x", codeTSTypeBudget)},
		},
	}
	declaration, cut := schemaToTS("large", "", nil, large)
	if !cut || len(declaration)+len(codeTypeCut) > codeTSTypeBudget || !strings.Contains(declaration, "Promise<unknown>") {
		t.Fatalf("oversized schema cut=%v, declaration bytes=%d", cut, len(declaration))
	}
}

func TestCodeToolDispatchRequiresEnabledChat(t *testing.T) {
	m, _ := testCodeServer(t)
	ctx := withChatActor(t, m, "chat-tools-off")
	if _, err := m.store.DB.ExecContext(ctx, "UPDATE sessions SET tools=0 WHERE id=?", "chat-tools-off"); err != nil {
		t.Fatal(err)
	}
	_, out, err := m.codeMode.handleExecute(ctx, m.codeCat, codeExecuteIn{Code: `return await tools.list_nodes();`})
	if err != nil || !strings.Contains(out.Error, errChatToolsOff.Error()) || out.Result != nil {
		t.Fatalf("disabled dispatch: %+v, %v", out, err)
	}
}

func TestCodeCellTerminationCancelsNestedTool(t *testing.T) {
	m, _ := testCodeServer(t)
	ctx := withChatActor(t, m, "chat-cancel-tool")
	started, stopped := make(chan struct{}), make(chan struct{})
	m.codeCat.add(toolCatalogEntry{
		name: "block", call: func(ctx context.Context, _ json.RawMessage) (json.RawMessage, error) {
			close(started)
			<-ctx.Done()
			close(stopped)
			return nil, ctx.Err()
		},
	})
	_, first, err := m.codeMode.handleExecute(ctx, m.codeCat, codeExecuteIn{
		Code: `const call = tools.block(); yield_control(); await call;`,
	})
	if err != nil || !first.Running {
		t.Fatalf("execute: %+v, %v", first, err)
	}
	select {
	case <-started:
	case <-ctx.Done():
		t.Fatal("tool never started")
	}
	_, last, err := m.codeMode.handleWait(ctx, codeWaitIn{CellID: first.CellID, Terminate: true})
	if err != nil || last.Error != "Stopped by wait_cell terminate" {
		t.Fatalf("terminate: %+v, %v", last, err)
	}
	select {
	case <-stopped:
	case <-ctx.Done():
		t.Fatal("tool did not observe cancellation")
	}
}

func TestToolsShRejectsMisnamedOrEmptyCommand(t *testing.T) {
	m, h := testCodeServer(t)
	ctx := withChatActor(t, m, "chat-sh-misnamed")
	for script, want := range map[string]string{
		`return await tools.sh({comand: "go test ./..."});`: `unknown field "comand"`,
		`return await tools.sh({cwd: "/tmp"});`:             "sh needs a command",
		`return await tools.sh("  ");`:                      "sh needs a command",
	} {
		_, out, err := m.codeMode.handleExecute(ctx, m.codeCat, codeExecuteIn{Code: script})
		if err != nil || !strings.Contains(out.Error, want) || len(h.execs) != 0 {
			t.Fatalf("%s: out=%+v err=%v execs=%v", script, out, err, h.execs)
		}
	}
	// Bash's key is accepted, because models reach for it first.
	h.legacyOutput = true // and an older peer's combined output arrives as stdout
	_, out, err := m.codeMode.handleExecute(ctx, m.codeCat, codeExecuteIn{Code: `return (await tools.sh({command: "go test ./..."})).stdout;`})
	if err != nil || out.Error != "" || out.Result != "ok" || len(h.execs) != 1 || h.execs[0].Cmd != "go test ./..." {
		t.Fatalf("command alias: out=%+v err=%v execs=%v", out, err, h.execs)
	}
}

func TestCodeOutputPreservesCaughtToolErrors(t *testing.T) {
	m, _ := testCodeServer(t)
	ctx := withChatActor(t, m, "chat-print-errors")
	code := `const results = await Promise.allSettled([tools.sh("")]); text(new Error("top-level")); text(results); return results;`
	_, out, err := m.codeMode.handleExecute(ctx, m.codeCat, codeExecuteIn{Code: code})
	const reason = `"reason":"Error: sh needs a command`
	result, marshalErr := json.Marshal(out.Result)
	if err != nil || marshalErr != nil || out.Error != "" || !strings.HasPrefix(out.Output, "Error: top-level") || !strings.Contains(out.Output, reason) || !strings.Contains(string(result), reason) {
		t.Fatalf("expected the tool error in printed output and result: %+v, %v", out, err)
	}
}

func TestCodeContentIsPlainText(t *testing.T) {
	for _, tc := range []struct {
		out  codeExecuteOut
		want string
	}{
		{codeExecuteOut{Output: "ok \"pkg\"\n", Result: map[string]any{"exit_code": 0}}, "ok \"pkg\"\n{\"exit_code\":0}"},
		{codeExecuteOut{Result: "line 1\nline 2"}, "line 1\nline 2"},
		{codeExecuteOut{Error: "boom", Line: 3}, "Error at line 3: boom"},
		{codeExecuteOut{Error: "Error: command timed out"}, "Error: command timed out"},
		{codeExecuteOut{Running: true, Message: "Script running with cell ID c1. Call wait_cell with this cell_id."}, "Script running with cell ID c1. Call wait_cell with this cell_id."},
		{codeExecuteOut{}, "(no output)"},
	} {
		got := codeContent(tc.out).Content[0].(*mcp.TextContent).Text
		if got != tc.want {
			t.Fatalf("got %q, want %q", got, tc.want)
		}
	}
}

// Agents call tool_search from scripts too; it used to be a bare "not a function".
func TestToolSearchFromScript(t *testing.T) {
	m, _ := testCodeServer(t)
	ctx := withChatActor(t, m, "chat-search")
	_, out, err := m.codeMode.handleExecute(ctx, m.codeCat, codeExecuteIn{Code: `return (await tools.tool_search({query: "sh"})).declarations;`})
	if text, _ := out.Result.(string); err != nil || out.Error != "" || !strings.Contains(text, "declare function sh(") {
		t.Fatalf("out=%+v err=%v", out, err)
	}
}

// answers waits only on pending tasks and returns their bare answers.
func TestAnswersWaitsForPendingTasks(t *testing.T) {
	m, _ := testCodeServer(t)
	ctx := withChatActor(t, m, "chat-answers")
	cat := newCatalog()
	var reads int
	var waited []string
	cat.add(toolCatalogEntry{name: "tasks", call: func(context.Context, json.RawMessage) (json.RawMessage, error) {
		reads++
		second := "working"
		if reads > 1 {
			second = "completed"
		}
		return json.Marshal(map[string]any{"tasks": []map[string]any{
			{"task_id": "t1", "state": "completed", "result": "893", "request": "long"},
			{"task_id": "t2", "state": second, "result": "Riga"},
		}})
	}})
	cat.add(toolCatalogEntry{name: "wait", call: func(_ context.Context, in json.RawMessage) (json.RawMessage, error) {
		waited = append(waited, string(in))
		return json.RawMessage(`{"reached":true}`), nil
	}})
	cell := &codeCell{e: m.codeMode, chat: "chat-answers", ctx: ctx, cancel: func() {}}
	out := cell.run(cat, `return JSON.stringify(await answers([{task_id: "t1"}, "t2"]));`)
	want := `[{"task_id":"t1","state":"completed","result":"893"},{"task_id":"t2","state":"completed","result":"Riga"}]`
	if out.Error != "" || out.Result != want || !slices.Equal(waited, []string{`{"task_ids":["t2"]}`}) {
		t.Fatalf("out=%+v waited=%v", out, waited)
	}
}

// A script's misnamed field fails with the tool's real fields instead of being dropped.
func TestScriptToolCallRejectsUnknownFields(t *testing.T) {
	m, _ := testCodeServer(t)
	ctx := withChatActor(t, m, "chat-fields")
	_, out, err := m.codeMode.handleExecute(ctx, m.codeCat, codeExecuteIn{Code: `return await tools.reply({task_id: "t1", message: "Copper"});`})
	if err != nil || !strings.Contains(out.Error, `reply: unknown field "message"; it takes {`) || !strings.Contains(out.Error, "text") {
		t.Fatalf("out=%+v err=%v", out, err)
	}
}

func TestTextValuesStartOnTheirOwnLine(t *testing.T) {
	m, _ := testCodeServer(t)
	ctx := withChatActor(t, m, "chat-text-lines")
	_, out, err := m.codeMode.handleExecute(ctx, m.codeCat, codeExecuteIn{Code: `text("a"); text({b: 1}); text("c\n"); text("d");`})
	if err != nil || out.Output != "a\n{\"b\":1}\nc\nd" {
		t.Fatalf("text: %q, %v", out.Output, err)
	}
}

func TestRunningCellNamesTheCallItWaitsOn(t *testing.T) {
	now := time.Now()
	c := &codeCell{id: "abc", started: now.Add(-42 * time.Second)}
	if got := c.progress(now); got != "Script running for 42s with cell ID abc. Call wait_cell with this cell_id." {
		t.Fatalf("idle: %q", got)
	}
	done := c.track("sh go test ./...")
	c.inflight[1] = codeInflight{title: "sh go test ./...", started: now.Add(-40 * time.Second)}
	c.track("read a.go")
	if got := c.progress(now); got != "Script running for 42s with cell ID abc. Waiting on sh go test ./... (40s) and 1 more. Call wait_cell with this cell_id." {
		t.Fatalf("busy: %q", got)
	}
	done()
	if len(c.inflight) != 1 {
		t.Fatalf("inflight after done: %v", c.inflight)
	}
	if got := ansiEscape.ReplaceAllString("\x1b[32m✓\x1b[39m ok \x1b[2K", ""); got != "✓ ok " {
		t.Fatalf("ansi: %q", got)
	}
}

// The base64 command wraps lines and ends with a newline, and agents mislabel types: the bytes decide.
func TestCodeImageAcceptsShellBase64AndSniffsType(t *testing.T) {
	jpeg := "\xff\xd8\xff\xe0\x00\x10JFIF\x00" + strings.Repeat("y", 200)
	encoded := base64.StdEncoding.EncodeToString([]byte(jpeg))
	wrapped := encoded[:76] + "\n" + encoded[76:] + "\n"
	for _, url := range []string{"data:image/png;base64," + wrapped, wrapped} {
		cell := &codeCell{}
		if err := cell.appendImage(url); err != nil || cell.images[0].(*mcp.ImageContent).MIMEType != "image/jpeg" {
			t.Fatalf("%q: %v", url[:30], err)
		}
	}
	if err := (&codeCell{}).appendImage("data:image/png;base64," + base64.StdEncoding.EncodeToString([]byte("plain text"))); err == nil {
		t.Fatal("text accepted as an image")
	}
}

func TestCodeImageHasSeparateOutputBudget(t *testing.T) {
	cell := &codeCell{}
	cell.appendText("visible text")
	png := "\x89PNG\r\n\x1a\n" + strings.Repeat("x", 256<<10)
	url := "data:image/png;base64," + base64.StdEncoding.EncodeToString([]byte(png))
	if err := cell.appendImage(url); err != nil {
		t.Fatal(err)
	}
	if err := cell.appendImage(url); err != nil {
		t.Fatal(err)
	}
	if err := cell.appendImage(url); err == nil || !strings.Contains(err.Error(), "640 KiB") {
		t.Fatalf("expected cumulative image limit, got %v", err)
	}
	var out codeExecuteOut
	cell.takeOutput(&out, 10)
	if out.Output != "visible text" || out.Truncated || len(out.images) != 2 || string(out.images[0].(*mcp.ImageContent).Data) != png {
		t.Fatalf("output text=%q truncated=%v images=%d", out.Output, out.Truncated, len(out.images))
	}
}
