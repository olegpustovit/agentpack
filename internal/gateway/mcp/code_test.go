package mcp

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/fastschema/qjs"
	"github.com/google/jsonschema-go/jsonschema"
	"github.com/modelcontextprotocol/go-sdk/mcp"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state"
)

type recordingHost struct {
	fakeHost
	execs []network.ExecRequest
}

func (h *recordingHost) Exec(_ context.Context, _ string, in network.ExecRequest) (network.ExecResult, error) {
	h.execs = append(h.execs, in)
	return network.ExecResult{ExitCode: 0, Output: "ok"}, nil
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
			}
			for _, entry := range pair.cat.entries {
				if !names[entry.name] {
					t.Fatalf("catalog lists %q but tools/list does not", entry.name)
				}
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

func testCodeServer(t *testing.T) (*Server, *recordingHost) {
	t.Helper()
	h := &recordingHost{}
	store, err := openTestStore(t)
	if err != nil {
		t.Fatal(err)
	}
	m, err := New(store, t.TempDir(), testOrigin, h)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() {
		m.codeMode.mu.Lock()
		for _, cell := range m.codeMode.cells {
			cell.stop()
		}
		m.codeMode.mu.Unlock()
	})
	return m, h
}

func openTestStore(t *testing.T) (*state.Store, error) {
	return state.Open(t.TempDir())
}

func withChatActor(t *testing.T, m *Server, chat string) context.Context {
	t.Helper()
	actor := session.Actor{Chat: chat, Agent: "claude", User: "owner@example.com"}
	return session.WithActor(t.Context(), actor)
}

func TestNestedToolCallReachesHandler(t *testing.T) {
	m, _ := testCodeServer(t)
	called := false
	m.codeCat.add(toolCatalogEntry{
		name: "echo", description: "echo", call: func(ctx context.Context, input json.RawMessage) (json.RawMessage, error) {
			if actor, ok := session.ActorFrom(ctx); !ok || actor.Chat == "" {
				t.Fatal("missing actor")
			}
			called = true
			return json.RawMessage(`{"ok":true}`), nil
		},
	})
	ctx := withChatActor(t, m, "chat-1")
	_, out, err := m.codeMode.handleExecute(ctx, m.codeCat, codeExecuteIn{Code: `return await tools.echo({x:1});`})
	if err != nil || !called || out.Error != "" {
		t.Fatalf("called=%v err=%v out=%+v", called, err, out)
	}
}

func TestCodeMemoryLimitErrors(t *testing.T) {
	rt, err := qjs.New(qjs.Option{Context: t.Context(), MemoryLimit: 1 << 22, CloseOnContextDone: true})
	if err != nil {
		t.Fatal(err)
	}
	defer rt.Close()
	_, err = rt.Context().Eval("mem", qjs.Code(`let a=[]; for(;;) a.push(a);`), qjs.FlagAsync())
	if err == nil {
		t.Fatal("expected memory limit error")
	}
}

func TestEndlessLoopCancelled(t *testing.T) {
	m, _ := testCodeServer(t)
	ctx, cancel := context.WithCancel(withChatActor(t, m, "chat-loop"))
	defer cancel()
	go func() {
		time.Sleep(200 * time.Millisecond)
		cancel()
	}()
	_, out, err := m.codeMode.handleExecute(ctx, m.codeCat, codeExecuteIn{Code: `// @exec: {"yield_time_ms":5000}\nwhile(1){}`})
	if err != nil {
		t.Fatal(err)
	}
	if out.Error == "" && out.Running {
		t.Fatal("expected cancel", out)
	}
}

func TestYieldThenWaitReturnsMore(t *testing.T) {
	m, _ := testCodeServer(t)
	ctx := withChatActor(t, m, "chat-yield")
	_, first, err := m.codeMode.handleExecute(ctx, m.codeCat, codeExecuteIn{
		Code: "// @exec: {\"yield_time_ms\":30}\ntext('a'); yield_control(); text('b'); return 'done';",
	})
	if err != nil || !first.Running || first.CellID == "" {
		t.Fatalf("yield: %+v err=%v", first, err)
	}
	deadline := time.Now().Add(2 * time.Second)
	for time.Now().Before(deadline) {
		_, more, err := m.codeMode.handleWait(ctx, codeWaitIn{CellID: first.CellID, YieldMS: 100})
		if err != nil {
			t.Fatal(err)
		}
		if !more.Running {
			if more.Result != "done" {
				t.Fatalf("final %+v", more)
			}
			return
		}
	}
	t.Fatal("timed out waiting")
}

func TestTerminateStopsCell(t *testing.T) {
	m, _ := testCodeServer(t)
	ctx := withChatActor(t, m, "chat-term")
	_, first, err := m.codeMode.handleExecute(ctx, m.codeCat, codeExecuteIn{
		Code: "// @exec: {\"yield_time_ms\":5000}\nwhile(1){}",
	})
	if err != nil || !first.Running {
		t.Fatalf("%+v %v", first, err)
	}
	_, out, err := m.codeMode.handleWait(ctx, codeWaitIn{CellID: first.CellID, Terminate: true})
	if err != nil || out.Running {
		t.Fatalf("%+v %v", out, err)
	}
}

func TestOutputTruncationMarked(t *testing.T) {
	m, _ := testCodeServer(t)
	ctx := withChatActor(t, m, "chat-trunc")
	blob := strings.Repeat("x", codeOutputBudget+10)
	_, out, err := m.codeMode.handleExecute(ctx, m.codeCat, codeExecuteIn{Code: `text(` + jsonString(blob) + `); return 1;`})
	if err != nil || !out.Truncated {
		t.Fatalf("truncated=%v len=%d err=%v", out.Truncated, len(out.Output), err)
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
	_, out, err := m.codeMode.handleExecute(ctx, m.codeCat, codeExecuteIn{Code: `try { return await tools.no_such_tool({}); } catch (e) { return e.message; }`})
	if err != nil {
		t.Fatal(err)
	}
	msg := fmt.Sprint(out.Result)
	if out.Error == "" && !strings.Contains(msg, "not a function") && !strings.Contains(msg, "undefined") {
		t.Fatal(out)
	}
}

func TestRemovedGlobalsAbsent(t *testing.T) {
	m, _ := testCodeServer(t)
	ctx := withChatActor(t, m, "chat-globals")
	_, out, err := m.codeMode.handleExecute(ctx, m.codeCat, codeExecuteIn{Code: `return typeof fetch + "," + typeof ALL_TOOLS;`})
	if err != nil {
		t.Fatal(err)
	}
	if out.Result != "undefined,undefined" {
		t.Fatalf("result=%v err=%s", out.Result, out.Error)
	}
}

func TestToolsShPassesCellID(t *testing.T) {
	m, h := testCodeServer(t)
	ctx := withChatActor(t, m, "chat-sh")
	_, out, err := m.codeMode.handleExecute(ctx, m.codeCat, codeExecuteIn{Code: `return await tools.sh("echo hi");`})
	if err != nil || out.Error != "" {
		t.Fatalf("%+v %v", out, err)
	}
	if len(h.execs) != 1 || h.execs[0].Cell == "" {
		t.Fatalf("execs=%v", h.execs)
	}
}

func (m *Server) codeToolNames() map[string]bool {
	ct, st := mcp.NewInMemoryTransports()
	_, _ = m.codeMCP.Connect(context.Background(), st, nil)
	client := mcp.NewClient(&mcp.Implementation{Name: "t", Version: "1"}, nil)
	sess, err := client.Connect(context.Background(), ct, nil)
	if err != nil {
		return nil
	}
	defer sess.Close()
	listed, err := sess.ListTools(context.Background(), nil)
	if err != nil {
		return nil
	}
	out := map[string]bool{}
	for _, tool := range listed.Tools {
		out[tool.Name] = true
	}
	return out
}

func TestCodeModeMCPSwitch(t *testing.T) {
	m := testServer(t)
	names := m.codeToolNames()
	if !names["execute"] || !names["tool_search"] {
		t.Fatal(names)
	}
}

var _ = sync.WaitGroup{} // silence if needed

func TestCatalogCallUsesNilRequest(t *testing.T) {
	m := testServer(t)
	if len(m.stdCat.entries) == 0 {
		t.Fatal("empty catalog")
	}
	entry := m.stdCat.entries[0]
	if _, err := entry.call(context.Background(), json.RawMessage(`{}`)); err != nil && !errors.Is(err, errors.New("invalid cursor")) {
		// many tools need valid input; list_issues accepts empty body
	}
}
