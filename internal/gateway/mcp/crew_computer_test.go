//go:build darwin || linux

package mcp

import (
	"bufio"
	"bytes"
	"context"
	"encoding/json"
	"fmt"
	"image"
	"image/png"
	"net"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/modelcontextprotocol/go-sdk/mcp"
	"github.com/olegpustovit/agentpack/internal/crew"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/session"
)

func TestCrewComputerAgentSocket(t *testing.T) {
	dir := computerTestDir(t)
	t.Setenv("AGENTPACK_COMPUTER_DIR", dir)
	own := computerTestListener(t, dir, "agent-a")
	other := computerTestListener(t, dir, "agent-b")
	if err := os.Symlink(other.Addr().String(), filepath.Join(dir, "link.sock")); err != nil {
		t.Fatal(err)
	}
	m := testServer(t)
	access, _ := computerTestGrant(t, m, "thread-a", "agent-a")

	var pngBytes bytes.Buffer
	if err := png.Encode(&pngBytes, image.NewRGBA(image.Rect(0, 0, 2, 1))); err != nil {
		t.Fatal(err)
	}
	capture, err := json.Marshal(map[string]any{"id": 1, "format": "png", "width": 2, "height": 1, "data": pngBytes.Bytes()})
	if err != nil {
		t.Fatal(err)
	}

	type socketCall struct{ tool, args, request, reply string }
	calls := []socketCall{
		{"window_list", "{}", `{"action":"window.list","id":1}`, `{"id":1,"windows":[{"title":"Agent A"}]}`},
		{"window_focus", `{"window":2}`, `{"action":"window.focus","id":1,"window":2}`, `{"id":1,"ok":true}`},
		{"a11y_tree", `{"window":2}`, `{"action":"a11y.tree","id":1,"window":2}`, `{"id":1,"nodes":[]}`},
		{"a11y_query", `{"window":2,"selector":"textbox"}`, `{"action":"a11y.query","id":1,"selector":"textbox","window":2}`, `{"id":1,"matches":[]}`},
		{"a11y_focus", `{"node":17}`, `{"action":"a11y.focus","id":1,"node":17}`, `{"id":1,"ok":true}`},
		{"a11y_press", `{"node":17}`, `{"action":"a11y.press","id":1,"node":17}`, "{\"type\":\"approval_pending\"}\n{\"id\":1,\"pending\":true}\n{\"id\":1,\"ok\":true,\"sealed\":true}"},
		{"a11y_press", `{"selector":"listitem"}`, `{"action":"a11y.press","id":1,"selector":"listitem"}`, `{"id":1,"frame":[0,0,320,240],"window":2}`},
		{"a11y_set_value", `{"selector":"textbox","value":""}`, `{"action":"a11y.set_value","id":1,"selector":"textbox","value":""}`, `{"id":1,"ok":true}`},
		{"input_type", `{"text":"hello"}`, `{"action":"input.type","id":1,"text":"hello"}`, `{"id":1,"error":"yielded"}`},
		{"screenshot", `{"region":[0,0,2,1]}`, `{"action":"screenshot","format":"png","id":1,"region":[0,0,2,1]}`, string(capture)},
		{"window_list", "{}", `{"action":"window.list","id":1}`, strings.Repeat("x", computerLineLimit+1)},
	}
	for _, address := range []string{
		"agentpack://start", "agentpack://start/",
		"forms.test/signup", "shop.test/checkout", "docs.test/protocol",
		"https://forms.test/signup",
		"agentpack://forms.test/signup", "agentpack://shop.test/checkout", "agentpack://docs.test/protocol",
	} {
		request := `{"action":"app.launch","app":"web","id":1}`
		if address != "agentpack://start" && address != "agentpack://start/" {
			request = fmt.Sprintf(`{"action":"app.launch","app":"web","id":1,"url":%q}`, strings.TrimPrefix(address, "agentpack://"))
		}
		calls = append(calls, socketCall{
			tool:    "app_launch",
			args:    fmt.Sprintf(`{"app":"web","url":%q}`, address),
			request: request,
			reply:   `{"id":1,"window":2}`,
		})
	}
	for _, tc := range calls {
		t.Run(tc.tool+"_"+tc.args, func(t *testing.T) {
			served := make(chan error, 1)
			go func() {
				served <- computerTestServe(own, tc.request, tc.reply)
			}()
			result := computerTestCall(t, m, access, tc.tool, tc.args)
			if err := <-served; err != nil {
				t.Fatal(err)
			}
			if tc.tool == "screenshot" {
				if len(result.Content) != 2 {
					t.Fatalf("screenshot missing metadata or image: %#v", result.Content)
				}
				if meta, ok := result.Content[0].(*mcp.TextContent); !ok || meta.Text != `{"format":"png","height":1,"width":2}` {
					t.Fatalf("bad screenshot metadata: %#v", result.Content[0])
				}
				if img, ok := result.Content[1].(*mcp.ImageContent); !ok || img.MIMEType != "image/png" || !bytes.Equal(img.Data, pngBytes.Bytes()) {
					t.Fatalf("bad screenshot content: %#v", result.Content[1])
				}
				return
			}
			last := tc.reply[strings.LastIndex(tc.reply, "\n")+1:]
			want := strings.TrimPrefix(last, `{"id":1,`)
			wantErr := tc.tool == "input_type" || len(tc.reply) > computerLineLimit
			if len(tc.reply) > computerLineLimit {
				want = `"error":"invalid_response","outcome":"unknown"}`
			}
			if got := result.Content[0].(*mcp.TextContent).Text; result.IsError != wantErr || got != "{"+want {
				t.Fatalf("result = %s (isError %t)", got, result.IsError)
			}
		})
	}

	otherThread, _ := computerTestGrant(t, m, "thread-b", "agent-a")
	served := make(chan error, 1)
	go func() {
		served <- computerTestServe(own, `{"action":"window.list","id":1}`, `{"id":1,"windows":[{"title":"Agent A"}]}`)
	}()
	shared := computerTestCall(t, m, otherThread, "window_list", "{}")
	if err := <-served; err != nil {
		t.Fatal(err)
	}
	if shared.IsError || shared.Content[0].(*mcp.TextContent).Text != `{"windows":[{"title":"Agent A"}]}` {
		t.Fatalf("same agent in a different thread lost its desktop: %#v", shared)
	}

	for _, tc := range []struct{ tool, args string }{
		{"window_list", `{"thread_id":"thread-b"}`},
		{"window_list", `{"agent_id":"agent-b"}`},
		{"window_list", fmt.Sprintf(`{"socket":%q}`, other.Addr().String())},
		{"app_launch", `{"app":"files","path":"/tmp"}`},
		{"app_launch", `{"app":"files","url":""}`},
		{"app_launch", `{"app":"terminal"}`},
		{"app_launch", `{"app":"web","url":"file:///tmp"}`},
		{"app_launch", `{"app":"web","url":"javascript:123"}`},
		{"app_launch", `{"app":"web","url":"agentpack://outside.test/"}`},
		{"app_launch", `{"app":"web","url":"agentpack://forms.test/signup/complete"}`},
		{"app_launch", `{"app":"web","url":"https://user:pass@example.com/"}`},
		{"a11y_press", `{"node":17,"selector":"textbox"}`},
		{"a11y_press", `{"node":0}`},
		{"a11y_press", `{"node":9007199254740992}`},
		{"screenshot", `{"format":"raw"}`},
		{"terminal_exec", `{"cmd":"pwd"}`},
	} {
		if got := computerTestCall(t, m, access, tc.tool, tc.args); !got.IsError {
			t.Errorf("unexpectedly accepted %s %s", tc.tool, tc.args)
		}
	}
	for _, agent := range []string{"../agent-b", "link"} {
		invalid, _ := computerTestGrant(t, m, "thread-a", agent)
		if got := computerTestCall(t, m, invalid, "window_list", "{}"); !got.IsError {
			t.Errorf("unexpectedly connected for agent %q", agent)
		}
	}
	invalid, _ := computerTestGrant(t, m, "../thread-b", "agent-a")
	if got := computerTestCall(t, m, invalid, "window_list", "{}"); !got.IsError {
		t.Error("invalid thread reached the agent's socket")
	}
	if err := os.Chmod(own.Addr().String(), 0660); err != nil {
		t.Fatal(err)
	}
	if got := computerTestCall(t, m, access, "window_list", "{}"); !got.IsError {
		t.Error("non-private socket accepted")
	}
	for _, l := range []*net.UnixListener{own, other} {
		_ = l.SetDeadline(time.Now().Add(25 * time.Millisecond))
		if conn, err := l.Accept(); err == nil {
			_ = conn.Close()
			t.Fatalf("refused input reached %s", l.Addr())
		} else if !os.IsTimeout(err) {
			t.Fatal(err)
		}
	}
}

func TestCrewComputerClosesPendingSocket(t *testing.T) {
	dir := computerTestDir(t)
	t.Setenv("AGENTPACK_COMPUTER_DIR", dir)
	l := computerTestListener(t, dir, "agent")
	m := testServer(t)
	for _, reason := range []string{"canceled turn", "canceled request"} {
		t.Run(reason, func(t *testing.T) {
			access, revoke := computerTestGrant(t, m, "thread", "agent")
			ctx, cancel := context.WithCancel(t.Context())
			defer cancel()
			body := `{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"a11y_press","arguments":{"node":17}}}`
			done := make(chan *httptest.ResponseRecorder, 1)
			go func() { done <- computerTestRequest(ctx, m, access, body) }()
			_ = l.SetDeadline(time.Now().Add(2 * time.Second))
			conn, err := l.Accept()
			if err != nil {
				t.Fatal(err)
			}
			defer conn.Close()
			_ = conn.SetDeadline(time.Now().Add(2 * time.Second))
			reader := bufio.NewReader(conn)
			if _, err := reader.ReadString('\n'); err != nil {
				t.Fatal(err)
			}
			if _, err := fmt.Fprintln(conn, `{"type":"approval_pending"}`); err != nil {
				t.Fatal(err)
			}
			select {
			case <-done:
				t.Fatal("approval event completed the tool call")
			case <-time.After(25 * time.Millisecond):
			}
			if reason == "canceled turn" {
				revoke()
			} else {
				cancel()
			}
			if _, err := reader.ReadByte(); err == nil || os.IsTimeout(err) {
				t.Fatalf("pending socket should close, got %v", err)
			}
			select {
			case w := <-done:
				if strings.Contains(w.Body.String(), "sealed") {
					t.Fatalf("interrupted call returned an approval: %s", w.Body)
				}
			case <-time.After(2 * time.Second):
				t.Fatal("interrupted MCP request did not return")
			}
		})
	}
}

func computerTestDir(t *testing.T) string {
	t.Helper()
	// Use a short absolute path to fit sun_path on macOS.
	dir, err := os.MkdirTemp("/tmp", "apc-")
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = os.RemoveAll(dir) })
	return dir
}

func computerTestListener(t *testing.T, dir, agent string) *net.UnixListener {
	t.Helper()
	path := filepath.Join(dir, agent+".sock")
	l, err := net.ListenUnix("unix", &net.UnixAddr{Name: path, Net: "unix"})
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = l.Close() })
	if err := os.Chmod(path, 0600); err != nil {
		t.Fatal(err)
	}
	return l
}

func computerTestServe(l *net.UnixListener, request, reply string) error {
	_ = l.SetDeadline(time.Now().Add(2 * time.Second))
	conn, err := l.Accept()
	if err != nil {
		return err
	}
	defer conn.Close()
	_ = conn.SetDeadline(time.Now().Add(2 * time.Second))
	line, err := bufio.NewReader(conn).ReadString('\n')
	if err != nil || line != request+"\n" {
		return fmt.Errorf("request = %q, want %q (%v)", line, request, err)
	}
	_, err = fmt.Fprintln(conn, reply)
	if len(reply) > computerLineLimit {
		return nil // An oversized reply can close the socket before the final byte is written.
	}
	return err
}

type computerTestAccess struct{ URL, Token string }

type computerHost struct {
	fakeHost
	turns map[string]context.Context
}

func (h *computerHost) CrewTurns() CrewTurns { return h }

func (h *computerHost) BindSessionTurn(ctx context.Context, actor session.Actor, link session.CrewLink) (context.Context, crew.Binding, func(), error) {
	turn := h.turns[actor.Chat]
	if turn == nil || turn.Err() != nil {
		return nil, crew.Binding{}, nil, context.Canceled
	}
	ctx, cancel := context.WithCancel(ctx)
	stop := context.AfterFunc(turn, cancel)
	return ctx, crew.Binding{AccountID: actor.Incarnation, AgentID: link.AgentID, ThreadID: link.ThreadID, TurnID: actor.Chat, Attempt: 1}, func() { stop(); cancel() }, nil
}

func (h *computerHost) ValidateCrewTurn(_ context.Context, b crew.Binding) bool {
	turn := h.turns[b.TurnID]
	return turn != nil && turn.Err() == nil
}

func computerTestGrant(t *testing.T, m *Server, thread, agent string) (computerTestAccess, func()) {
	t.Helper()
	host, ok := m.host.(*computerHost)
	if !ok {
		host = &computerHost{turns: make(map[string]context.Context)}
		m.host = host
	}
	id := "session-" + network.RandomToken()[:16]
	token := id + "." + network.RandomToken()
	path := network.ChatToolsTokenPath(m.home, id)
	if err := os.MkdirAll(filepath.Dir(path), 0700); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(path, []byte(token), 0600); err != nil {
		t.Fatal(err)
	}
	actor := session.BrowserActor("owner@example.com")
	actor.Incarnation = "owner"
	link := session.CrewLink{AgentID: agent, ThreadID: thread, TurnChat: true}
	if err := session.UpsertSession(t.Context(), m.store.DB, session.SessionInfo{ID: id, Harness: "claude", Transport: "acp", Tools: true, CrewLink: &link, StartedBy: &actor}); err != nil {
		t.Fatal(err)
	}
	ctx, revoke := context.WithCancel(t.Context())
	host.turns[id] = ctx
	t.Cleanup(revoke)
	return computerTestAccess{m.loopback + "/mcp", token}, revoke
}

func computerTestCall(t *testing.T, m *Server, access computerTestAccess, tool, args string) *mcp.CallToolResult {
	t.Helper()
	body := fmt.Sprintf(`{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":%q,"arguments":%s}}`, tool, args)
	w := computerTestRequest(t.Context(), m, access, body)
	var response struct {
		Result *mcp.CallToolResult
		Error  *struct{ Message string }
	}
	if err := json.Unmarshal(w.Body.Bytes(), &response); w.Code != 200 || err != nil {
		t.Fatalf("MCP call: %d %q (%v)", w.Code, w.Body, err)
	}
	if response.Result == nil && response.Error != nil {
		return &mcp.CallToolResult{IsError: true}
	}
	if response.Result == nil || len(response.Result.Content) == 0 {
		t.Fatalf("missing MCP result: %s", w.Body)
	}
	return response.Result
}

func computerTestRequest(ctx context.Context, m *Server, access computerTestAccess, body string) *httptest.ResponseRecorder {
	r := httptest.NewRequestWithContext(ctx, "POST", access.URL, strings.NewReader(body))
	r.RemoteAddr = "127.0.0.1:2345"
	r.Header.Set("Content-Type", "application/json")
	r.Header.Set("Accept", "application/json, text/event-stream")
	r.Header.Set("MCP-Protocol-Version", "2025-11-25")
	r.Header.Set("Authorization", "Bearer "+access.Token)
	w := httptest.NewRecorder()
	m.ServeHTTP(w, r)
	return w
}
