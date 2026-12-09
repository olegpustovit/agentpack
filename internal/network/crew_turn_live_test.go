//go:build crew_live && (darwin || (linux && (amd64 || arm64)))

package network

import (
	"context"
	"errors"
	"net/http"
	"net/http/httptest"
	"os"
	"os/exec"
	"strings"
	"sync/atomic"
	"testing"
	"time"

	sdkacp "github.com/coder/acp-go-sdk"
	mcpsdk "github.com/modelcontextprotocol/go-sdk/mcp"
	"github.com/olegpustovit/agentpack/internal/crew"
	"github.com/olegpustovit/agentpack/internal/harness"
	"github.com/olegpustovit/agentpack/internal/harness/claude"
)

func TestCrewTurnLive(t *testing.T) {
	if os.Getenv("AGENTPACK_TEST_LIVE_CREW") != "1" {
		t.Skip("set AGENTPACK_TEST_LIVE_CREW=1 to run a real Claude turn")
	}
	for _, exe := range []string{"claude", "node"} {
		if _, err := exec.LookPath(exe); err != nil {
			t.Skipf("requires %s", exe)
		}
	}
	if _, err := crew.Sandbox(); err != nil {
		t.Skip(err)
	}
	credential, err := os.ReadFile(claude.CredentialFile())
	if errors.Is(err, os.ErrNotExist) {
		t.Skip("requires a local Claude sign-in file")
	}
	if err != nil {
		t.Fatal("could not read the local Claude sign-in file")
	}
	if expires := claude.Freshness(credential); !claude.ValidCredential(credential) || (!expires.IsZero() && time.Until(expires) <= 0) {
		t.Skip("requires a valid local Claude OAuth access token")
	}
	runtime, err := NewCrewRuntime(func() (harness.CrewProvision, error) {
		return claude.ProvisionCrew(t.Context(), credential)
	})
	if err != nil {
		t.Fatal(err)
	}
	server := mcpsdk.NewServer(&mcpsdk.Implementation{Name: "test-crew", Version: "1"}, nil)
	handler := mcpsdk.NewStreamableHTTPHandler(func(_ *http.Request) *mcpsdk.Server { return server }, nil)
	var connected atomic.Bool
	httpServer := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path != crew.MCPPath || r.Header.Get("Authorization") != "Bearer "+crew.TokenPrefix+"test" {
			w.WriteHeader(http.StatusUnauthorized)
			return
		}
		connected.Store(true)
		handler.ServeHTTP(w, r)
	}))
	defer httpServer.Close()
	binding := crew.Binding{AccountID: "live-test", ThreadID: "thread", AgentID: "agent", TurnID: "turn", Attempt: 1}
	access := crew.Access{Binding: binding, URL: httpServer.URL + crew.MCPPath, Token: crew.TokenPrefix + "test"}
	admit := func(context.Context, string) ([]sdkacp.ContentBlock, error) {
		return []sdkacp.ContentBlock{sdkacp.TextBlock("Reply with only this word: ready")}, nil
	}
	ctx, cancel := context.WithTimeout(t.Context(), time.Minute)
	defer cancel()
	result, err := RunCrewTurn(ctx, t.TempDir(), "claude", "haiku", admit, binding, access, runtime)
	if err != nil {
		t.Fatalf("Claude turn (authenticated MCP request: %t): %v", connected.Load(), err)
	}
	if !connected.Load() {
		t.Fatal("Claude did not connect to authenticated loopback Crew MCP")
	}
	if !strings.EqualFold(strings.TrimSpace(result.Message), "ready") {
		t.Fatal("Claude did not return the expected one-word response")
	}
}
