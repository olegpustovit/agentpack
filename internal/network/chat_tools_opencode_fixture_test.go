package network

import (
	"bufio"
	"encoding/json"
	"fmt"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"sync/atomic"
	"testing"
)

// Runs as a loopback fixture for the isolated OpenCode source checkout: apply
// testdata/opencode-crew-continuity.patch to OpenCode v2.2.2 (098aa7fd), then in packages/cli run
// AGENTPACK_TEST_BRIDGE=<agentpack binary> AGENTPACK_TEST_CREW_RELAY=<go test -c of this package>
// bun test test/acp/crew-feasibility.subprocess.test.ts
func TestOpenCodeCrewOriginFixture(t *testing.T) {
	home := os.Getenv("AGENTPACK_TEST_CREW_RELAY_HOME")
	if home == "" {
		t.Skip("requires an isolated fixture home")
	}
	const chat = "session-crew-feasibility"
	secret := RandomToken()
	first, next := CrewAttemptID("fixture:echo", 1), CrewAttemptID("fixture:echo", 2)
	cs := NewConversationSession(nil, nil)
	cs.crewAttempt, cs.crewPrompting, cs.delivering = first, true, 1
	var upstreamCalls, attestations atomic.Int32
	var initializations atomic.Int32
	var recoveredCatalog atomic.Bool
	var tools chatTools
	upstream := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Method == http.MethodGet {
			w.WriteHeader(http.StatusMethodNotAllowed)
			return
		}
		var req struct {
			ID     json.RawMessage
			Method string
			Params struct {
				Name      string
				Arguments map[string]any
				Meta      map[string]json.RawMessage `json:"_meta"`
			}
		}
		if err := json.NewDecoder(r.Body).Decode(&req); err != nil {
			http.Error(w, "malformed fixture request", http.StatusBadRequest)
			return
		}
		var result any
		switch req.Method {
		case "initialize":
			initializations.Add(1)
			result = map[string]any{"protocolVersion": "2025-11-25", "capabilities": map[string]any{"tools": map[string]any{}}, "serverInfo": map[string]any{"name": "fixture", "version": "1"}}
		case "notifications/initialized":
			w.WriteHeader(http.StatusAccepted)
			return
		case "tools/list":
			if upstreamCalls.Load() == 1 && attestations.Load() == 2 {
				recoveredCatalog.Store(true)
			}
			result = map[string]any{"tools": []any{map[string]any{"name": "echo", "inputSchema": map[string]any{"type": "object", "properties": map[string]any{"label": map[string]any{"type": "string"}}, "required": []string{"label"}, "additionalProperties": false}}}}
		case "tools/call":
			call := upstreamCalls.Add(1)
			wantLabel := "current"
			if call == 2 {
				wantLabel = "follow-on"
			}
			proof := r.Header.Values(crewDeliveryHeader)
			if len(proof) != 1 || proof[0] != signCrewDelivery(secret, tools.token, next) ||
				req.Params.Name != "echo" || len(req.Params.Arguments) != 1 || req.Params.Arguments["label"] != wantLabel ||
				call > 2 || (call == 2 && !recoveredCatalog.Load()) ||
				req.Params.Meta[crewOriginKey] != nil || len(req.Params.Meta["ai.opencode/sessionID"]) == 0 {
				t.Error("forwarded call lost its exact attempt, public metadata, or argument scope")
				http.Error(w, "unexpected fixture call", http.StatusBadRequest)
				return
			}
			result = map[string]any{"content": []any{map[string]any{"type": "text", "text": "accepted"}}}
		default:
			http.Error(w, "unsupported fixture method", http.StatusMethodNotAllowed)
			return
		}
		if req.Method != "tools/call" && len(r.Header.Values(crewDeliveryHeader)) != 0 {
			t.Error("discovery unexpectedly carried delivery proof")
		}
		w.Header().Set("Content-Type", "application/json")
		_ = json.NewEncoder(w).Encode(map[string]any{"jsonrpc": "2.0", "id": req.ID, "result": result})
	}))
	t.Cleanup(upstream.Close)
	if err := os.MkdirAll(filepath.Dir(ChatToolsTokenPath(home, chat)), 0o700); err != nil {
		t.Fatal(err)
	}
	node, err := json.Marshal(NodeRecord{Address: strings.TrimPrefix(upstream.URL, "http://"), Secret: secret})
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(home, "network", "node.json"), node, 0o600); err != nil {
		t.Fatal(err)
	}
	tools = newChatTools(home, chat, func(string) string {
		t.Error("unexpected legacy attestation")
		return ""
	}, func(token, capability string) string {
		attestations.Add(1)
		return cs.crewOriginProof(secret, token, capability)
	})
	if tools.Close == nil {
		t.Fatal("start gated relay")
	}
	t.Cleanup(tools.Close)
	ready, err := json.Marshal(map[string]string{"url": tools.URL, "bearer": tools.token,
		"first": crewOriginCapability(secret, tools.token, first), "next": crewOriginCapability(secret, tools.token, next)})
	if err != nil {
		t.Fatal(err)
	}
	// Pass secrets through a private scratch file so test output remains clean.
	if err := os.WriteFile(filepath.Join(home, "relay.tmp"), ready, 0o600); err != nil {
		t.Fatal(err)
	}
	if err := os.Rename(filepath.Join(home, "relay.tmp"), filepath.Join(home, "relay.ready")); err != nil {
		t.Fatal(err)
	}
	input := bufio.NewScanner(os.Stdin)
	for input.Scan() {
		switch input.Text() {
		case "next":
			cs.mu.Lock()
			cs.crewAttempt = next
			cs.mu.Unlock()
		case "ready":
			if upstreamCalls.Load() != 1 || attestations.Load() != 1 {
				t.Error("A reached relay before release or B did not pass")
			}
		case "counts":
			fmt.Fprintf(os.Stdout, "counts %d %d\n", upstreamCalls.Load(), attestations.Load())
			continue
		case "done":
			if upstreamCalls.Load() != 2 || attestations.Load() != 3 || initializations.Load() != 1 || !recoveredCatalog.Load() {
				t.Errorf("unexpected connection state: calls=%d attestations=%d initializes=%d recoveredCatalog=%t",
					upstreamCalls.Load(), attestations.Load(), initializations.Load(), recoveredCatalog.Load())
			}
		default:
			t.Fatal("invalid fixture command")
		}
		fmt.Fprintln(os.Stdout, "ack")
	}
	if err := input.Err(); err != nil {
		t.Fatal(err)
	}
}
