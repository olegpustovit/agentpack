package network

import (
	"context"
	"errors"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"strings"
	"testing"

	sdkacp "github.com/coder/acp-go-sdk"
	"github.com/olegpustovit/agentpack/internal/acp/acptest"
	"github.com/olegpustovit/agentpack/internal/crew"
	"github.com/olegpustovit/agentpack/internal/harness"
)

func TestCrewTurn(t *testing.T) {
	if os.Getenv("CLAUDE_CODE_OAUTH_TOKEN") == "crew-fake-auth" {
		agent := &crewTestAgent{ReplayAgent: acptest.NewReplayAgent(nil)}
		agent.conn = sdkacp.NewAgentSideConnection(agent, os.Stdout, os.Stdin)
		<-agent.conn.Done()
		os.Exit(0)
	}
	if !crew.Supported("claude") {
		t.Skip("crew isolation is unsupported on this operating system")
	}
	t.Setenv("AGENTPACK_TEST_ACP", "1") // Ordinary test fixture mode cannot select the crew adapter.
	t.Setenv("GITHUB_TOKEN", "must-not-inherit")
	t.Setenv("AGENTPACK_CREW_TEST_SECRET", "must-not-inherit")
	program, err := os.Executable()
	if err != nil {
		t.Fatal(err)
	}
	home := t.TempDir()
	binding := crew.Binding{AccountID: "incarnation", ThreadID: "thread", AgentID: "agent", TurnID: "turn", Attempt: 1}
	access := crew.Access{Binding: binding, URL: "http://127.0.0.1:7480" + crew.MCPPath, Token: crew.TokenPrefix + "test"}
	var workspace string
	wantModel := "claude-fake-model"
	admit := func(_ context.Context, model string) ([]sdkacp.ContentBlock, error) {
		if model != wantModel {
			return nil, fmt.Errorf("admitted model %q, want %q", model, wantModel)
		}
		if _, err := os.Stat(filepath.Join(workspace, "handshake-complete")); err != nil {
			return nil, fmt.Errorf("prompt admitted before session handshake: %w", err)
		}
		return []sdkacp.ContentBlock{sdkacp.TextBlock("one"), sdkacp.TextBlock("two")}, nil
	}
	if _, err := RunCrewTurn(t.Context(), home, "claude", "claude-fake-model", admit, binding, access, CrewRuntime{}); err == nil {
		t.Fatal("ran without a configured isolation boundary")
	}
	mismatched := access
	mismatched.Binding.Attempt++
	if _, err := RunCrewTurn(t.Context(), home, "claude", "claude-fake-model", admit, binding, mismatched, CrewRuntime{}); err == nil || !strings.Contains(err.Error(), "configuration") {
		t.Fatalf("mismatched MCP access: %v", err)
	}
	released := make(chan struct{}, 2)
	runtime := CrewRuntime{CrewProvision: harness.CrewProvision{Adapter: program, Native: program, OAuthToken: "crew-fake-auth"}}
	runtime.Isolate = func(_ context.Context, cmd *exec.Cmd, work, privateHome, mcpURL string) (func() error, error) {
		workspace = work
		if mcpURL != access.URL || cmd.Dir != workspace || workspace == privateHome {
			return nil, errors.New("wrong confinement inputs")
		}
		for _, dir := range []string{workspace, privateHome} {
			entries, err := os.ReadDir(dir)
			if err != nil || len(entries) != 0 {
				return nil, fmt.Errorf("fresh private directory: %v", err)
			}
		}
		cmd.Path = program
		cmd.Args = []string{program, "-test.run=^TestCrewTurn$"}
		return func() error { released <- struct{}{}; return nil }, nil
	}
	var previous string
	for _, override := range []string{"claude-fake-model", ""} {
		wantModel = CmpOr(override, "claude-default-model")
		got, err := RunCrewTurn(t.Context(), home, "claude", override, admit, binding, access, runtime)
		if err != nil {
			t.Fatal(err)
		}
		if got.Message != "final answer" || got.SessionID == previous || ValidSessionID(got.SessionID) {
			t.Fatalf("unexpected crew outcome %#v", got)
		}
		previous = got.SessionID
		if got.Usage.Used == nil || *got.Usage.Used != 0 || got.Usage.Size == nil || *got.Usage.Size != 100 ||
			got.Usage.Input == nil || *got.Usage.Input != 12 || got.Usage.Output == nil || *got.Usage.Output != 5 || got.Usage.Cost == nil || *got.Usage.Cost != 0.02 {
			t.Fatalf("unexpected usage %+v", got.Usage)
		}
		select {
		case <-released:
		default:
			t.Fatal("adapter resources were not released")
		}
		if entries, err := os.ReadDir(filepath.Join(home, "crew")); err != nil || len(entries) != 0 {
			t.Fatalf("crew scratch retained: %v, %v", entries, err)
		}
	}
	if _, err := os.Stat(filepath.Join(home, "network")); !errors.Is(err, os.ErrNotExist) {
		t.Fatalf("crew created a generic worker registry: %v", err)
	}
	if sessions, err := Sessions(t.Context(), home); err != nil || len(sessions) != 0 {
		t.Fatalf("generic sessions = %v, %v", sessions, err)
	}
}

type crewTestAgent struct {
	*acptest.ReplayAgent
	conn *sdkacp.AgentSideConnection
}

func (*crewTestAgent) Initialize(_ context.Context, req sdkacp.InitializeRequest) (sdkacp.InitializeResponse, error) {
	caps := req.ClientCapabilities
	if caps.Terminal || caps.Fs.ReadTextFile || caps.Fs.WriteTextFile || caps.Elicitation != nil || len(caps.Meta) != 0 {
		return sdkacp.InitializeResponse{}, errors.New("crew advertised native capabilities")
	}
	return sdkacp.InitializeResponse{ProtocolVersion: sdkacp.ProtocolVersionNumber,
		AgentCapabilities: sdkacp.AgentCapabilities{McpCapabilities: sdkacp.McpCapabilities{Http: true}}}, nil
}

func (*crewTestAgent) NewSession(_ context.Context, req sdkacp.NewSessionRequest) (sdkacp.NewSessionResponse, error) {
	if len(req.McpServers) != 1 || req.McpServers[0].Http == nil || req.McpServers[0].Http.Name != crew.MCPName ||
		!strings.HasSuffix(req.McpServers[0].Http.Url, crew.MCPPath) {
		return sdkacp.NewSessionResponse{}, errors.New("wrong crew MCP server")
	}
	headers := req.McpServers[0].Http.Headers
	if len(headers) != 1 || headers[0].Name != "Authorization" || headers[0].Value != "Bearer crew-test" {
		return sdkacp.NewSessionResponse{}, errors.New("wrong crew MCP credential")
	}
	config, _ := req.Meta["claudeCode"].(map[string]any)
	opts, _ := config["options"].(map[string]any)
	if opts["strictMcpConfig"] != true || opts["persistSession"] != false ||
		opts["allowDangerouslySkipPermissions"] != false {
		return sdkacp.NewSessionResponse{}, errors.New("missing restricted Claude options")
	}
	for _, key := range []string{"tools", "skills", "settingSources", "plugins"} {
		if values, ok := opts[key].([]any); !ok || len(values) != 0 {
			return sdkacp.NewSessionResponse{}, errors.New("ambient Claude options")
		}
	}
	if os.Getenv("CLAUDE_CODE_DISABLE_AUTO_MEMORY") != "1" || os.Getenv("GITHUB_TOKEN") != "" ||
		os.Getenv("AGENTPACK_CREW_TEST_SECRET") != "" || os.Getenv("AGENTPACK_TEST_ACP") != "" ||
		filepath.Dir(os.Getenv("HOME")) != filepath.Dir(req.Cwd) || filepath.Base(req.Cwd) != "work" {
		return sdkacp.NewSessionResponse{}, errors.New("ambient configuration leaked")
	}
	if err := os.WriteFile(filepath.Join(req.Cwd, "handshake-complete"), nil, 0600); err != nil {
		return sdkacp.NewSessionResponse{}, err
	}
	model := "claude-default-model"
	if override, ok := opts["model"]; ok {
		if override != "claude-fake-model" {
			return sdkacp.NewSessionResponse{}, errors.New("unexpected model override")
		}
		model = "claude-fake-model"
	}
	return sdkacp.NewSessionResponse{SessionId: "private-fake", ConfigOptions: []sdkacp.SessionConfigOption{{
		Select: &sdkacp.SessionConfigOptionSelect{Id: "model", Type: "select", Name: "Model", CurrentValue: sdkacp.SessionConfigValueId(model),
			Options: sdkacp.SessionConfigSelectOptions{Ungrouped: &sdkacp.SessionConfigSelectOptionsUngrouped{{Value: sdkacp.SessionConfigValueId(model), Name: "Claude"}}}},
	}}}, nil
}

func (a *crewTestAgent) Prompt(ctx context.Context, req sdkacp.PromptRequest) (sdkacp.PromptResponse, error) {
	if len(req.Prompt) != 2 || req.Prompt[0].Text.Text != "one" || req.Prompt[1].Text.Text != "two" {
		return sdkacp.PromptResponse{}, errors.New("wrong crew prompt blocks")
	}
	id := req.SessionId
	path := filepath.Join(os.Getenv("PWD"), "worker-canary")
	if err := os.WriteFile(path, []byte("test"), 0600); err != nil {
		return sdkacp.PromptResponse{}, err
	}
	_, readErr := a.conn.ReadTextFile(ctx, sdkacp.ReadTextFileRequest{SessionId: id, Path: path})
	_, writeErr := a.conn.WriteTextFile(ctx, sdkacp.WriteTextFileRequest{SessionId: id, Path: path, Content: "changed"})
	terminal, terminalErr := a.conn.CreateTerminal(ctx, sdkacp.CreateTerminalRequest{SessionId: id, Command: "true"})
	if slices.Contains([]error{readErr, writeErr, terminalErr}, nil) || terminal.TerminalId != "" {
		return sdkacp.PromptResponse{}, errors.New("native callback was accepted")
	}
	if content, _ := os.ReadFile(path); string(content) != "test" {
		return sdkacp.PromptResponse{}, errors.New("worker canary changed")
	}
	result, err := a.conn.RequestPermission(ctx, sdkacp.RequestPermissionRequest{SessionId: id,
		ToolCall: sdkacp.ToolCallUpdate{ToolCallId: "subagent"}, Options: []sdkacp.PermissionOption{
			{OptionId: "permit", Name: "Permit", Kind: sdkacp.PermissionOptionKindAllowOnce},
			{OptionId: "refuse", Name: "Refuse", Kind: sdkacp.PermissionOptionKindRejectOnce},
		}})
	if err != nil || result.Outcome.Selected == nil || result.Outcome.Selected.OptionId != "refuse" {
		return sdkacp.PromptResponse{}, errors.New("native permission granted")
	}
	for _, n := range []sdkacp.SessionNotification{
		{SessionId: id, Update: textCrewChunk("working")},
		{SessionId: id, Update: sdkacp.SessionUpdate{AgentThoughtChunk: &sdkacp.SessionUpdateAgentThoughtChunk{SessionUpdate: "agent_thought_chunk", Content: sdkacp.TextBlock("private thought")}}},
		{SessionId: id, Update: textCrewChunk("final ")},
		{SessionId: id, Update: textCrewChunk("answer")},
		{SessionId: "child", Update: textCrewChunk("from another session")},
		{SessionId: id, Update: sdkacp.SessionUpdate{UsageUpdate: &sdkacp.SessionUsageUpdate{SessionUpdate: "usage_update", Size: 100, Cost: &sdkacp.Cost{Amount: 0.02, Currency: "USD"}}}},
		{SessionId: "child", Update: sdkacp.SessionUpdate{UsageUpdate: &sdkacp.SessionUsageUpdate{SessionUpdate: "usage_update", Used: 27, Size: 54}}},
	} {
		if err := a.conn.SessionUpdate(ctx, n); err != nil {
			return sdkacp.PromptResponse{}, err
		}
	}
	return sdkacp.PromptResponse{StopReason: sdkacp.StopReasonEndTurn, Usage: &sdkacp.Usage{InputTokens: 12, OutputTokens: 5}}, nil
}

func textCrewChunk(text string) sdkacp.SessionUpdate {
	return sdkacp.SessionUpdate{AgentMessageChunk: &sdkacp.SessionUpdateAgentMessageChunk{
		SessionUpdate: "agent_message_chunk", Content: sdkacp.TextBlock(text),
	}}
}
