package mcp

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"image"
	"image/color"
	"image/png"
	"net/http/httptest"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"syscall"
	"testing"
	"time"

	"github.com/modelcontextprotocol/go-sdk/jsonrpc"
	"github.com/modelcontextprotocol/go-sdk/mcp"
	"golang.org/x/oauth2"
)

// Run with AGENTPACK_TEST_COMPUTER_APP='/path/to/AgentPack Computer.app' go test -count=1 ./internal/gateway/mcp -run '^TestCrewComputerNative$'.
func TestCrewComputerNative(t *testing.T) {
	bundle := os.Getenv("AGENTPACK_TEST_COMPUTER_APP")
	if bundle == "" {
		t.Skip("set AGENTPACK_TEST_COMPUTER_APP to a signed AgentPack Computer.app bundle with Web support")
	}
	bundle, err := filepath.Abs(bundle)
	if err != nil {
		t.Fatal(err)
	}
	ctx, cancel := context.WithTimeout(t.Context(), 30*time.Second)
	defer cancel()
	if out, err := exec.CommandContext(ctx, "/usr/bin/codesign", "--verify", "--strict", bundle).CombinedOutput(); err != nil {
		t.Fatalf("verify app signature: %v\n%s", err, out)
	}
	dir := computerTestDir(t)
	t.Setenv("AGENTPACK_COMPUTER_DIR", dir)
	t.Setenv("AGENTPACK_COMPUTER_HOME", t.TempDir())
	binary := filepath.Join(bundle, "Contents", "MacOS", "AgentPack Computer")
	for _, desktop := range []struct{ agent, theme string }{{"agent-a", "--light"}, {"agent-b", "--dark"}} {
		cmd := exec.CommandContext(ctx, binary, "--headless", "--crew-agent", desktop.agent, desktop.theme)
		cmd.SysProcAttr = &syscall.SysProcAttr{Setpgid: true}
		cmd.Stderr = t.Output()
		cmd.WaitDelay = 2 * time.Second
		if err := cmd.Start(); err != nil {
			t.Fatalf("start %s: %v", desktop.agent, err)
		}
		t.Cleanup(func() {
			_ = syscall.Kill(-cmd.Process.Pid, syscall.SIGKILL)
			_ = cmd.Wait()
		})
		for path := filepath.Join(dir, desktop.agent+".sock"); !privateComputerFile(path, os.ModeSocket|0600); {
			if ctx.Err() != nil {
				t.Fatalf("waiting for %s: %v", path, ctx.Err())
			}
			time.Sleep(25 * time.Millisecond)
		}
	}

	m := testServer(t)
	httpServer := httptest.NewServer(m)
	t.Cleanup(httpServer.Close)
	m.loopback = httpServer.URL
	connect := func(access computerTestAccess) *mcp.ClientSession {
		t.Helper()
		client := mcp.NewClient(&mcp.Implementation{Name: "crew-computer-test", Version: "1"}, nil)
		session, err := client.Connect(ctx, &mcp.StreamableClientTransport{
			Endpoint: access.URL, HTTPClient: oauth2.NewClient(ctx, oauth2.StaticTokenSource(&oauth2.Token{AccessToken: access.Token})),
			DisableStandaloneSSE: true, MaxRetries: -1,
		}, nil)
		if err != nil {
			t.Fatal(err)
		}
		t.Cleanup(func() { _ = session.Close() })
		return session
	}
	a, revoke := computerTestGrant(t, m, "thread-a", "agent-a")
	a2, _ := computerTestGrant(t, m, "thread-b", "agent-a")
	b, _ := computerTestGrant(t, m, "thread-c", "agent-b")
	first, sameAgent, otherAgent := connect(a), connect(a2), connect(b)

	// Sample the themed wallpaper below the top bar, away from clocks and controls.
	capture := func(session *mcp.ClientSession) color.NRGBA {
		t.Helper()
		got, err := session.CallTool(ctx, &mcp.CallToolParams{Name: "screenshot", Arguments: map[string]any{"region": [4]int{16, 96, 32, 16}}})
		if err != nil || got == nil || got.IsError || len(got.Content) != 2 {
			t.Fatalf("capture: %v, %v", got, err)
		}
		content, ok := got.Content[1].(*mcp.ImageContent)
		if !ok || content.MIMEType != "image/png" {
			t.Fatal("capture did not return image/png")
		}
		frame, err := png.Decode(bytes.NewReader(content.Data))
		if err != nil {
			t.Fatal(err)
		}
		if frame.Bounds() != image.Rect(0, 0, 64, 32) {
			t.Fatalf("capture bounds = %v, want 64x32", frame.Bounds())
		}
		return color.NRGBAModel.Convert(frame.At(32, 16)).(color.NRGBA)
	}
	light, shared, dark := capture(first), capture(sameAgent), capture(otherAgent)
	if light != shared || light.R <= dark.R || light.G <= dark.G || light.B <= dark.B {
		t.Fatalf("expected the same light wallpaper for agent A and dark wallpaper for agent B, got %v, %v, %v", light, shared, dark)
	}
	fields := func(name string, args map[string]any) map[string]any {
		t.Helper()
		got, err := first.CallTool(ctx, &mcp.CallToolParams{Name: name, Arguments: args})
		if err != nil || got == nil || got.IsError || len(got.Content) != 1 {
			t.Fatalf("%s: %v, %v", name, got, err)
		}
		var result map[string]any
		content, ok := got.Content[0].(*mcp.TextContent)
		if !ok || json.Unmarshal([]byte(content.Text), &result) != nil {
			t.Fatalf("%s: expected JSON text, got %v", name, got.Content[0])
		}
		return result
	}
	note := fields("app_launch", map[string]any{"app": "notes"})["window"]
	fields("window_focus", map[string]any{"window": note})
	fields("a11y_set_value", map[string]any{"window": note, "selector": "textbox", "value": "Crew smoke test"})
	files := fields("app_launch", map[string]any{"app": "files"})["window"]
	folderArgs := map[string]any{"window": files, "selector": "listitem[name='notes']"}
	for {
		got := fields("a11y_query", folderArgs)["matches"]
		if matches, ok := got.([]any); ok && len(matches) == 1 {
			break
		}
		select {
		case <-ctx.Done():
			t.Fatalf("waiting for Notes autosave: %v", ctx.Err())
		case <-time.After(25 * time.Millisecond):
		}
	}
	if opened, ok := fields("a11y_press", folderArgs)["window"].(float64); !ok || opened == files {
		t.Fatalf("opening Notes from Files returned window %v", opened)
	}
	fields("app_launch", map[string]any{"app": "web", "url": "agentpack://start"})
	fields("app_launch", map[string]any{"app": "web", "url": "agentpack://forms.test/signup"})
	for _, call := range []mcp.CallToolParams{
		{Name: "screenshot", Arguments: map[string]any{"agent_id": "agent-b"}},
		{Name: "app_launch", Arguments: map[string]any{"app": "terminal"}},
	} {
		got, err := first.CallTool(ctx, &call)
		if err != nil || got == nil || !got.IsError || len(got.Content) != 1 {
			t.Fatalf("%s: expected argument validation error, got %v, %v", call.Name, got, err)
		}
		message, ok := got.Content[0].(*mcp.TextContent)
		if !ok || !strings.Contains(message.Text, "invalid_arguments") {
			t.Fatalf("%s: expected rejection before socket dispatch, got %v", call.Name, got.Content[0])
		}
	}
	_, err = first.CallTool(ctx, &mcp.CallToolParams{Name: "terminal_exec"})
	var rpcErr *jsonrpc.Error
	if !errors.As(err, &rpcErr) || rpcErr.Code != jsonrpc.CodeInvalidParams || !strings.Contains(rpcErr.Message, "unknown tool") {
		t.Fatalf("terminal_exec: expected unknown tool, got %v", err)
	}
	revoke()
	if got, err := first.CallTool(ctx, &mcp.CallToolParams{Name: "window_list"}); err != nil || got == nil || !got.IsError {
		t.Fatalf("canceled turn: expected tool refusal, got %v, %v", got, err)
	}
	if got, err := sameAgent.CallTool(ctx, &mcp.CallToolParams{Name: "window_list"}); err != nil || got == nil || got.IsError {
		t.Fatalf("revoking one grant invalidated the other: %v, %v", got, err)
	}

	t.Logf("64x32 PNG wallpaper RGB samples: agent A and its second grant %v, agent B %v", light, dark)
}
