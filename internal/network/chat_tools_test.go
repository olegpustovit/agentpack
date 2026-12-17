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
	tools := workerChatTools(home, WorkerRecord{ID: "session-x"}, nil)
	defer tools.Close()
	if tools.crewCapability != nil || tools.originGate != nil {
		t.Fatal("ordinary chat received Crew credentials")
	}
	response, err := http.Get(tools.URL)
	if err != nil {
		t.Fatal(err)
	}
	response.Body.Close()
	if name, _, _ := net.SplitHostPort(host); name != "127.0.0.1" {
		t.Fatalf("gateway saw Host %q, want a loopback address", host)
	}
}

func TestCrewDeliveryRelay(t *testing.T) {
	const session = "session-tools-fixture"
	secret := strings.Repeat("c", 64)
	first, next := CrewAttemptID("route:fixture-item", 1), CrewAttemptID("route:fixture-item", 2)
	fixtureToken := session + "." + strings.Repeat("a", 64)
	if got := signCrewDelivery(secret, fixtureToken, first); got != first+".ddaa75a6a57f8e0dba2ce5798053336d3a13785d67d70fc39ef0f6e0386c99f1" {
		t.Fatal("delivery proof does not match the Rust authorization vector")
	}

	home := t.TempDir()
	seen := make(chan []string, 1)
	upstream := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		seen <- r.Header.Values(crewDeliveryHeader)
		w.WriteHeader(http.StatusNoContent)
	}))
	defer upstream.Close()
	if err := os.MkdirAll(filepath.Dir(ChatToolsTokenPath(home, session)), 0o700); err != nil {
		t.Fatal(err)
	}
	nodePath := filepath.Join(home, "network", "node.json")
	data, err := json.Marshal(NodeRecord{Address: strings.TrimPrefix(upstream.URL, "http://"), Secret: secret})
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(nodePath, data, 0o600); err != nil {
		t.Fatal(err)
	}

	cs := NewConversationSession(nil, nil)
	cs.crewAttempt, cs.crewPrompting, cs.delivering = first, true, 1
	captured := make(chan string, 1)
	tools := NewChatTools(home, session, func(token string) string {
		proof := cs.crewDeliveryProof(secret, token)
		captured <- proof
		return proof
	})
	if tools.Close == nil {
		t.Fatal("start chat tools relay")
	}
	defer tools.Close()
	// Let the relay capture proof while the gateway address is unavailable.
	if err := os.Rename(nodePath, nodePath+".waiting"); err != nil {
		t.Fatal(err)
	}
	client := &http.Client{Timeout: 4 * time.Second}
	defer client.CloseIdleConnections()
	call := func(headers http.Header) error {
		r, err := http.NewRequestWithContext(t.Context(), http.MethodPost, tools.URL, strings.NewReader("{}"))
		if err != nil {
			return err
		}
		r.Header = headers
		response, err := client.Do(r)
		if err != nil {
			return err
		}
		return response.Body.Close()
	}
	auth := "Bearer " + tools.token
	h := http.Header{"Authorization": {auth}}
	h.Add(crewDeliveryHeader, signCrewDelivery(secret, tools.token, next))
	result := make(chan error, 1)
	go func() { result <- call(h) }()
	select {
	case proof := <-captured:
		if proof != signCrewDelivery(secret, tools.token, first) {
			t.Fatal("relay did not capture the delivering attempt")
		}
	case <-time.After(3 * time.Second):
		t.Fatal("deliver proof before gateway dial")
	}
	cs.mu.Lock()
	cs.crewAttempt = next
	cs.mu.Unlock()
	if err := os.Rename(nodePath+".waiting", nodePath); err != nil {
		t.Fatal(err)
	}
	if err := <-result; err != nil {
		t.Fatal(err)
	}
	if got := <-seen; len(got) != 1 || got[0] != signCrewDelivery(secret, tools.token, first) {
		t.Fatal("delayed request must keep its original proof and strip the inbound proof")
	}

	for _, headers := range []http.Header{
		{"Authorization": {auth, auth}},
		{"Authorization": {"Bearer invalid"}},
		{"Authorization": {auth}, "Origin": {"http://127.0.0.1"}, "Connection": {"Origin"}},
		{"Authorization": {auth}, "Forwarded": {"for=127.0.0.1"}},
	} {
		headers.Set(crewDeliveryHeader, signCrewDelivery(secret, tools.token, next))
		if err := call(headers); err != nil {
			t.Fatal(err)
		}
		if got := <-seen; len(got) != 0 {
			t.Fatal("relay forwarded proof from an ineligible request")
		}
	}
	if err := call(http.Header{"Authorization": {auth}}); err != nil {
		t.Fatal(err)
	}
	if got := <-seen; len(got) != 1 || got[0] != signCrewDelivery(secret, tools.token, next) {
		t.Fatal("subsequent request did not attest the successor")
	}
}
