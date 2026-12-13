package network

import (
	"context"
	"encoding/json"
	"net"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	sdkacp "github.com/coder/acp-go-sdk"
	"github.com/olegpustovit/agentpack/internal/acp/acptest"
)

func TestChatGetsAgentpackToolsOverHTTPOrTheStdioBridge(t *testing.T) {
	bridge := &sdkacp.McpServerStdio{Name: "agentpack", Command: "/bin/agentpack", Args: []string{"mcp-bridge", "chat:session-x", "--url", "http://127.0.0.1:7420/mcp"}, Env: []sdkacp.EnvVariable{}}
	tools := chatTools{URL: "http://127.0.0.1:7420/mcp", token: "session-x.secret", bridge: bridge}
	for _, http := range []bool{true, false} {
		agent := &authReplayAgent{ReplayAgent: acptest.NewReplayAgent(nil), agentCapabilities: sdkacp.AgentCapabilities{McpCapabilities: sdkacp.McpCapabilities{Http: http}}}
		connection, cleanup := authReplayConnection(agent)
		if _, err := initializeACPSession(context.Background(), connection, t.TempDir(), "", "", "", tools, nil); err != nil {
			t.Fatal(err)
		}
		cleanup()
		servers := agent.newRequest.McpServers
		if !http {
			// Every ACP agent takes stdio servers; the token stays in the chat's private file.
			if len(servers) != 1 || servers[0].Stdio == nil || servers[0].Stdio.Command != bridge.Command || strings.Join(servers[0].Stdio.Args, " ") != strings.Join(bridge.Args, " ") || strings.Contains(strings.Join(servers[0].Stdio.Args, " "), "secret") {
				t.Fatalf("agent without HTTP MCP: %+v", servers)
			}
			continue
		}
		if len(servers) != 1 || servers[0].Http == nil || servers[0].Http.Name != "agentpack" || servers[0].Http.Url != tools.URL ||
			servers[0].Http.Headers[0].Value != "Bearer session-x.secret" {
			t.Fatalf("mcpServers: %+v", servers)
		}
	}
}

func TestGatewayDialerWaitsForARestartingGateway(t *testing.T) {
	home := t.TempDir()
	listener, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	defer listener.Close()
	go func() {
		time.Sleep(300 * time.Millisecond) // the new gateway publishes its address after the old one is gone
		data, _ := json.Marshal(NodeRecord{Address: listener.Addr().String(), Secret: strings.Repeat("s", 64)})
		_ = os.MkdirAll(filepath.Join(home, "network"), 0o700)
		_ = os.WriteFile(filepath.Join(home, "network", "node.json"), data, 0o600)
	}()
	conn, err := gatewayDialer(home, 10*time.Second)(t.Context(), "tcp", "gateway")
	if err != nil {
		t.Fatal(err)
	}
	conn.Close()
	if _, err := gatewayDialer(t.TempDir(), 600*time.Millisecond)(t.Context(), "tcp", "gateway"); err == nil {
		t.Fatal("a gateway that never returns must fail the call after the wait")
	}
}

// Regression: the relay once sent "Host: gateway", which the gateway's MCP server answers with 403 invalid Host header.
func TestChatToolsRelayKeepsALoopbackHostHeader(t *testing.T) {
	home := t.TempDir()
	var host string
	upstream := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) { host = r.Host }))
	defer upstream.Close()
	data, _ := json.Marshal(NodeRecord{Address: strings.TrimPrefix(upstream.URL, "http://"), Secret: strings.Repeat("s", 64)})
	if err := os.MkdirAll(filepath.Join(home, "network", "sessions", "session-x"), 0o700); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(home, "network", "node.json"), data, 0o600); err != nil {
		t.Fatal(err)
	}
	tools := NewChatTools(home, "session-x")
	defer tools.Close()
	response, err := http.Get(tools.URL)
	if err != nil {
		t.Fatal(err)
	}
	response.Body.Close()
	if name, _, _ := net.SplitHostPort(host); name != "127.0.0.1" {
		t.Fatalf("gateway saw Host %q, want a loopback address", host)
	}
}
