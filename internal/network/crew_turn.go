package network

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"net"
	"net/url"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"time"

	sdkacp "github.com/coder/acp-go-sdk"
	"github.com/olegpustovit/agentpack/internal/acp"
	"github.com/olegpustovit/agentpack/internal/crew"
	"github.com/olegpustovit/agentpack/internal/harness/claude"
	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/paths"
	"github.com/olegpustovit/agentpack/internal/session"
)

// CrewRuntime is provisioned by the trusted dispatcher for the approved host and runtime versions.
// Isolate must confine the command and its descendants to their private workspace and home, the
// read-only runtime they need, with network access for crew MCP and the provider. Its release
// callback must tear down descendants, even when the adapter was killed or failed to start.
type CrewRuntime struct {
	Adapter, Claude, OAuthToken string
	Isolate                     func(ctx context.Context, cmd *exec.Cmd, workspace, home, mcpURL string) (release func() error, err error)
}

// NewCrewRuntime uses Main's standard runtime paths. The dispatcher must supply the Claude
// sign-in JSON authorized for the current account incarnation. Agent sign-ins on Main are global,
// so only carry its owner credential into a turn when the account actually owns that sign-in.
func NewCrewRuntime(ctx context.Context, credential []byte) (CrewRuntime, error) {
	sandbox, err := crew.Sandbox()
	if err != nil {
		return CrewRuntime{}, err
	}
	adapter, native, token, err := claude.ProvisionCrew(ctx, credential)
	if err != nil {
		return CrewRuntime{}, err
	}
	// The pinned adapter resides at <tree>/node_modules/@agentclientprotocol/claude-agent-acp/dist/index.js.
	// Mount only that tree's node_modules, never the adapters cache or state root.
	modules, ok := strings.CutSuffix(adapter, filepath.FromSlash("/@agentclientprotocol/claude-agent-acp/dist/index.js"))
	if !ok || filepath.Base(modules) != "node_modules" {
		return CrewRuntime{}, errors.New("pinned Claude ACP adapter has an unexpected layout")
	}
	return CrewRuntime{Adapter: adapter, Claude: native, OAuthToken: token,
		Isolate: func(_ context.Context, cmd *exec.Cmd, workspace, home, mcpURL string) (func() error, error) {
			endpoint, err := url.Parse(mcpURL)
			if err != nil || endpoint.Port() == "" || !net.ParseIP(endpoint.Hostname()).IsLoopback() {
				return nil, errors.New("crew sandbox requires a valid MCP port")
			}
			return crew.Isolate(sandbox, cmd, workspace, home, endpoint.Port(), modules, native)
		}}, nil
}

// RunCrewTurn launches one private ACP conversation. Its scratch directory and bounded ACP log
// are outside the generic worker registry, session tables, history and usage aggregation.
func RunCrewTurn(ctx context.Context, home, harness, model string, blocks []sdkacp.ContentBlock, binding crew.Binding, access crew.Access, runtime CrewRuntime) (out crew.Result, result error) {
	ctx, event := obs.Start(ctx, "worker", "crew_turn")
	event.Set("turn_id", binding.TurnID)
	event.Set("attempt", binding.Attempt)
	step := "validate"
	defer func() {
		if result != nil {
			event.Set("step", step)
			event.Fail(fmt.Errorf("crew turn failed at %s", step))
		}
		event.End()
	}()
	if !crew.Supported(harness) || model == "" || !binding.Valid() || binding != access.Binding || !filepath.IsAbs(home) || !validCrewMCP(access) {
		return out, errors.New("invalid crew turn configuration")
	}
	if runtime.Isolate == nil {
		return out, errors.New("crew runtime isolation is unavailable")
	}
	// Galley supplies text blocks. Resource links may name files outside the private workspace.
	size := 0
	for _, block := range blocks {
		if block.Text == nil || block.Validate() != nil || len(block.Text.Text) > (64<<10)-size || len(block.Text.Meta) != 0 {
			return out, errors.New("crew prompt must contain bounded text blocks")
		}
		size += len(block.Text.Text)
	}
	if size == 0 {
		return out, errors.New("crew prompt is empty")
	}
	ctx, cancel := context.WithTimeout(ctx, 5*time.Minute)
	defer cancel()
	step = "workspace"
	root := filepath.Join(home, "crew")
	if err := paths.EnsurePrivateDirectory(root); err != nil {
		return out, fmt.Errorf("protect crew workspace root: %w", err)
	}
	// The directory name is generated here and never interpreted as an ordinary session ID.
	root, err := filepath.EvalSymlinks(root)
	if err != nil {
		return out, fmt.Errorf("resolve crew workspace root: %w", err)
	}
	dir, err := os.MkdirTemp(root, "turn-")
	if err != nil {
		return out, fmt.Errorf("create crew workspace: %w", err)
	}
	defer func() {
		if err := os.RemoveAll(dir); err != nil {
			_, cleanup := obs.Start(ctx, "worker", "crew_cleanup")
			cleanup.Set("turn_id", binding.TurnID)
			cleanup.Fail(errors.New("remove crew scratch directory"))
			cleanup.End()
			result = errors.Join(result, errors.New("remove crew scratch directory"))
		}
	}()
	workspace, privateHome := filepath.Join(dir, "work"), filepath.Join(dir, "home")
	for _, path := range []string{workspace, privateHome} {
		if err := os.Mkdir(path, 0700); err != nil {
			return out, fmt.Errorf("create crew runtime directory: %w", err)
		}
	}
	out.SessionID = filepath.Base(dir)
	launch := WorkerLaunch{
		Purpose: crew.Purpose,
		Session: session.SessionInfo{ID: out.SessionID, Harness: harness, Directory: workspace},
		tools:   chatTools{URL: access.URL, token: access.Token, name: crew.MCPName},
		crew:    &runtime, crewModel: model,
	}
	step = "handshake"
	conv, cleanup, err := startACPConversation(ctx, launch, dir, NewConversationSession(nil, nil))
	if err != nil {
		if NeedsSignIn(err) {
			return out, errors.New("crew provider authentication required")
		}
		return out, crewACPError(ctx, "crew ACP startup failed")
	}
	step = "prompt"
	response, err := conv.crewPrompt(ctx, blocks)
	cleanup() // Drain the ACP updates before projecting the outcome or removing scratch data.
	entries := conv.Log.Snapshot()
	if err != nil || ctx.Err() != nil {
		out.Usage = crewUsage(entries, sdkacp.PromptResponse{})
		if NeedsSignIn(err) {
			return out, errors.New("crew provider authentication required")
		}
		return out, crewACPError(ctx, "crew ACP prompt failed")
	}
	step = "outcome"
	out.Usage = crewUsage(entries, response)
	if response.StopReason != sdkacp.StopReasonEndTurn || conv.Log.Truncated() {
		return out, errors.New("crew ACP turn did not complete")
	}
	out.Message = crewFinalMessage(entries)
	if len(out.Message) > 64<<10 {
		out.Message = ""
		return out, errors.New("crew reply exceeds the item size limit")
	}
	return out, nil
}

func crewACPError(ctx context.Context, message string) error {
	if err := ctx.Err(); err != nil {
		return err
	}
	return errors.New(message)
}

func validCrewMCP(access crew.Access) bool {
	endpoint, err := url.Parse(access.URL)
	return err == nil && endpoint.Scheme == "http" && net.ParseIP(endpoint.Hostname()).IsLoopback() &&
		endpoint.Port() != "" && endpoint.Path == crew.MCPPath && endpoint.User == nil && endpoint.RawQuery == "" && endpoint.Fragment == "" &&
		strings.HasPrefix(access.Token, crew.TokenPrefix)
}

func crewFinalMessage(entries []acp.LogEntry) string {
	var message strings.Builder
	var betweenMessages bool
	for _, entry := range entries {
		item, ok := TranscriptItem(entry)
		if !ok || item.Subagent != "" {
			continue
		}
		switch item.Kind {
		case "message":
			if betweenMessages {
				message.Reset()
			}
			betweenMessages = false
			message.WriteString(item.Text)
		case "thought", "tool":
			betweenMessages = true
		}
	}
	return message.String()
}

func crewUsage(entries []acp.LogEntry, response sdkacp.PromptResponse) crew.Usage {
	var usage crew.Usage
	for _, entry := range entries {
		if entry.Kind != "usage_update" {
			continue
		}
		var occupancy struct {
			Used     *int64 `json:"used"`
			Size     *int64 `json:"size"`
			Subagent string `json:"_subagent"`
		}
		if json.Unmarshal(entry.Payload, &occupancy) != nil || occupancy.Subagent != "" {
			continue
		}
		if occupancy.Used != nil && occupancy.Size != nil && *occupancy.Used >= 0 && *occupancy.Size > 0 {
			usage.Used, usage.Size = occupancy.Used, occupancy.Size
		}
		if measured, ok := acp.ParseUsage(entry); ok && measured.CostTotalMicros >= 0 {
			cost := float64(measured.CostTotalMicros) / 1e6
			usage.Cost = &cost
		}
	}
	if response.Usage != nil {
		measured, ok := acp.ParseUsage(acp.LogEntry{Kind: "turn_end", Payload: MustRawJSON(response)})
		if ok && measured.InputTokens >= 0 {
			usage.Input = &measured.InputTokens
		}
		if ok && measured.OutputTokens >= 0 {
			usage.Output = &measured.OutputTokens
		}
	}
	return usage
}
