package network_test

import (
	"context"
	"io"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
	"time"

	"github.com/modelcontextprotocol/go-sdk/mcp"
	"github.com/olegpustovit/agentpack/internal/gateway"
	"github.com/olegpustovit/agentpack/internal/network"
)

// A tool call the agent made in an earlier Crew turn and sent late keeps its own request and is
// denied, while the current turn's calls on the same MCP connection go through before and after it.
func TestCrewDelayedCallOverEachTransport(t *testing.T) {
	for _, transport := range []string{"http", "stdio"} {
		t.Run(transport, func(t *testing.T) {
			const chat = "session-crew-delayed"
			first, next := network.CrewAttemptID("route:delayed", 1), network.CrewAttemptID("route:delayed", 2)
			type arrival struct{ label, proof string }
			arrivals := make(chan arrival, 8)
			server := mcp.NewServer(&mcp.Implementation{Name: "gateway-fixture", Version: "1"}, nil)
			mcp.AddTool(server, &mcp.Tool{Name: "echo"}, func(_ context.Context, req *mcp.CallToolRequest, in struct {
				Label string `json:"label"`
			}) (*mcp.CallToolResult, any, error) {
				arrivals <- arrival{in.Label, req.Extra.Header.Get(network.CrewDeliveryHeader)}
				return &mcp.CallToolResult{Content: []mcp.Content{&mcp.TextContent{Text: in.Label}}}, nil, nil
			})
			upstream := httptest.NewServer(mcp.NewStreamableHTTPHandler(func(*http.Request) *mcp.Server { return server }, &mcp.StreamableHTTPOptions{JSONResponse: true}))
			t.Cleanup(upstream.Close)
			home := t.TempDir()
			relay := network.StartCrewOriginRelay(t, home, chat, strings.TrimPrefix(upstream.URL, "http://"), strings.Repeat("c", 64), first)

			// A deadline, not a wait: a response matched to the wrong request would otherwise hang the call.
			ctx, cancel := context.WithTimeout(t.Context(), 5*time.Second)
			defer cancel()
			var agentTransport mcp.Transport
			if transport == "http" {
				agentTransport = &mcp.StreamableClientTransport{Endpoint: relay.URL, DisableStandaloneSSE: true, HTTPClient: &http.Client{
					Transport: bearer{relay.Token, http.DefaultTransport}}}
			} else {
				stdinR, stdinW := io.Pipe()
				stdoutR, stdoutW := io.Pipe()
				exited := make(chan struct{})
				go func() {
					defer close(exited)
					defer stdoutW.Close()
					_, _ = gateway.RunMCPBridge(ctx, gateway.MCPBridgeOptions{Home: home, ID: "chat:" + chat, URL: relay.URL,
						Stdin: stdinR, Stdout: stdoutW, Stderr: io.Discard})
				}()
				t.Cleanup(func() { _ = stdinW.Close(); <-exited })
				agentTransport = &mcp.IOTransport{Reader: stdoutR, Writer: stdinW}
			}
			session, err := mcp.NewClient(&mcp.Implementation{Name: "agent", Version: "1"}, nil).Connect(ctx, agentTransport, nil)
			if err != nil {
				t.Fatal(err)
			}
			t.Cleanup(func() { _ = session.Close() })
			call := func(label, capability string) error {
				t.Helper()
				result, err := session.CallTool(ctx, &mcp.CallToolParams{Name: "echo", Arguments: map[string]string{"label": label},
					Meta: mcp.Meta{network.CrewOriginKey: capability}})
				if err == nil && result.IsError {
					t.Fatalf("%s: tool error", label)
				}
				return err
			}
			arrived := func(label, attempt string) {
				t.Helper()
				select {
				case got := <-arrivals:
					if got != (arrival{label, relay.Proof(attempt)}) {
						t.Fatalf("gateway received %q, want %q attested to its own turn", got.label, label)
					}
				default:
					t.Fatalf("%s did not reach the gateway", label)
				}
			}

			// The agent freezes turn A's capability on its call, then holds the call past the end of A.
			late := relay.Capability(first)
			if err := call("first", late); err != nil {
				t.Fatal(err)
			}
			arrived("first", first)
			relay.Advance(next)
			current := relay.Capability(next)
			if err := call("current", current); err != nil {
				t.Fatal(err)
			}
			arrived("current", next)
			if err := call("late", late); err == nil || !strings.Contains(err.Error(), network.CrewToolDenied) {
				t.Fatalf("late call from turn A: %v", err)
			}
			select {
			case got := <-arrivals:
				t.Fatalf("denied call %q reached the gateway", got.label)
			default:
			}
			if tools, err := session.ListTools(ctx, nil); err != nil || len(tools.Tools) != 1 {
				t.Fatalf("catalog after the denial: %v", err)
			}
			if err := call("follow-on", current); err != nil {
				t.Fatalf("follow-on call on the same connection: %v", err)
			}
			arrived("follow-on", next)
		})
	}
}

type bearer struct {
	token string
	base  http.RoundTripper
}

func (b bearer) RoundTrip(r *http.Request) (*http.Response, error) {
	r = r.Clone(r.Context())
	r.Header.Set("Authorization", "Bearer "+b.token)
	return b.base.RoundTrip(r)
}
