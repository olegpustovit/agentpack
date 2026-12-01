package network

import (
	"cmp"
	"context"
	"crypto/rand"
	"encoding/json"
	"errors"
	"net/http"
	"path/filepath"
	"runtime"

	sdkacp "github.com/coder/acp-go-sdk"
	"github.com/olegpustovit/agentpack/internal/acp"
	base "github.com/olegpustovit/agentpack/internal/harness"
	"github.com/olegpustovit/agentpack/internal/harness/registry"
	"github.com/olegpustovit/agentpack/internal/hooks"
)

// chatShell is what code mode's sh needs from a chat's running agent: the client that logs and asks
// for it, the agent's environment, and the staged hooks of its harness (none for Grok).
type chatShell struct {
	client  *acp.HarnessClient
	env     []string
	dir     string
	session string
	hooks   hooks.Renderer
	specs   string
}

// newChatShell is the shell of a chat whose agent runs launchCtx's staging with env.
func newChatShell(client *acp.HarnessClient, env []string, launch WorkerLaunch, launchCtx base.LaunchContext, target base.Target) *chatShell {
	shell := &chatShell{client: client, env: env, dir: launchCtx.WorkspaceRoot, session: launch.Session.ID}
	if entry, err := registry.ByTarget(target); err == nil && entry.Hooks != nil {
		if root, err := entry.Root(base.StageContext{ProjectRoot: launchCtx.ProjectRoot, WorkspaceRoot: launchCtx.WorkspaceRoot, Mode: launchCtx.Mode, LaunchTarget: &target}); err == nil {
			shell.hooks, shell.specs = entry.Hooks, hooks.HookAssetRoot(target, root)
		}
	}
	return shell
}

func (cs *ConversationSession) setShell(shell *chatShell) {
	cs.mu.Lock()
	cs.shell = shell
	cs.mu.Unlock()
}

// RegisterExec runs local sh and lets the gateway bracket its own calls with
// /exec/ask (remote sh) or /exec/start (catalog tools), then /exec/done.
func (worker *WorkerHTTP) RegisterExec(mux *http.ServeMux) {
	// serve reads the body into a fresh value, then answers with what call returns for it.
	serve := func(path string, call func(context.Context, *chatShell, *http.Request, http.ResponseWriter) (any, error)) {
		mux.HandleFunc("POST "+path, func(w http.ResponseWriter, r *http.Request) {
			event := worker.observe(r.Context(), path)
			defer event.End()
			conv := worker.conversationSession()
			conv.mu.Lock()
			shell := conv.shell
			conv.mu.Unlock()
			if shell == nil {
				event.Fail(errors.New("chat agent is not running"))
				http.Error(w, "the chat's agent is not running", http.StatusConflict)
				return
			}
			result, err := call(r.Context(), shell, r, w)
			if err != nil {
				event.Fail(errors.New("worker exec request failed"))
			}
			switch {
			case errors.Is(err, errBadExec):
			case err != nil:
				http.Error(w, err.Error(), http.StatusConflict)
			default:
				WriteJSON(w, result)
			}
		})
	}
	serve("/exec", func(ctx context.Context, shell *chatShell, r *http.Request, w http.ResponseWriter) (any, error) {
		var req ExecRequest
		if !ReadJSON(w, r, &req) {
			return nil, errBadExec
		}
		return shell.run(ctx, req)
	})
	serve("/exec/ask", func(ctx context.Context, shell *chatShell, r *http.Request, w http.ResponseWriter) (any, error) {
		var req ExecRequest
		if !ReadJSON(w, r, &req) {
			return nil, errBadExec
		}
		call, err := shell.ask(ctx, req)
		return map[string]string{"call": call}, err
	})
	serve("/exec/start", func(_ context.Context, shell *chatShell, r *http.Request, w http.ResponseWriter) (any, error) {
		var req CellToolStart
		if !ReadJSON(w, r, &req) {
			return nil, errBadExec
		}
		call := shell.begin(req.Title, req.Cell, "cell-", sdkacp.ToolKindOther, req.Input)
		return map[string]string{"call": call}, nil
	})
	serve("/exec/done", func(_ context.Context, shell *chatShell, r *http.Request, w http.ResponseWriter) (any, error) {
		var req ExecFinish
		if !ReadJSON(w, r, &req) {
			return nil, errBadExec
		}
		var failed error
		if req.Error != "" {
			failed = errors.New(req.Error)
		}
		shell.finish(req.Call, req.Cell, req.Result, failed)
		return map[string]bool{"done": true}, nil
	})
}

// errBadExec marks a request ReadJSON already answered.
var errBadExec = errors.New("invalid exec request")

// begin logs a tool call of cell, as the agent's own calls are.
func (s *chatShell) begin(title, cell, prefix string, kind sdkacp.ToolKind, input any) string {
	call := prefix + rand.Text()
	s.client.LogCellUpdate(sdkacp.StartToolCall(sdkacp.ToolCallId(call), title,
		sdkacp.WithStartKind(kind), sdkacp.WithStartStatus(sdkacp.ToolCallStatusInProgress),
		sdkacp.WithStartRawInput(input)), cell)
	return call
}

// finish completes the row begin made: failed on an error or a nonzero exit.
func (s *chatShell) finish(call, cell string, result ExecResult, err error) {
	status, output := sdkacp.ToolCallStatusCompleted, result.Output
	if err != nil {
		status, output = sdkacp.ToolCallStatusFailed, err.Error()
	} else if result.ExitCode != 0 {
		status = sdkacp.ToolCallStatusFailed
	}
	output = output[max(0, len(output)-ExecLoggedOutputLimit):]
	s.client.LogCellUpdate(sdkacp.UpdateToolCall(sdkacp.ToolCallId(call),
		sdkacp.WithUpdateStatus(status), sdkacp.WithUpdateRawOutput(output)), cell)
}

// ask logs the row of a command for another machine and asks the chat, always: bypass does not
// answer for a command that runs on a machine other than this chat's.
// shortcut: remote commands always ask (the plan's open question); flip always to false to follow bypass.
func (s *chatShell) ask(ctx context.Context, req ExecRequest) (string, error) {
	call := s.begin(req.Machine+": "+req.Cmd, req.Cell, "sh-", sdkacp.ToolKindExecute, map[string]string{"command": req.Cmd})
	const always = true
	if err := s.permit(ctx, call, req.Machine+": "+req.Cmd, always); err != nil {
		s.finish(call, req.Cell, ExecResult{}, err)
		return "", err
	}
	return call, nil
}

func (s *chatShell) permit(ctx context.Context, call, title string, always bool) error {
	allowed, err := s.client.AskCommand(ctx, call, title, always)
	if err == nil && !allowed {
		err = errors.New("permission denied")
	}
	return err
}

// run is sh on the chat's machine: the row, PreToolUse hooks, the prompt, the command in the
// chat folder with the agent's environment, PostToolUse hooks, the result on the row.
func (s *chatShell) run(ctx context.Context, req ExecRequest) (result ExecResult, err error) {
	call := s.begin(req.Cmd, req.Cell, "sh-", sdkacp.ToolKindExecute, map[string]string{"command": req.Cmd})
	defer func() { s.finish(call, req.Cell, result, err) }()
	if runtime.GOOS == "windows" {
		return ExecResult{}, ErrShellWindows
	}
	dir := req.Cwd
	if dir == "" || !filepath.IsAbs(dir) {
		dir = filepath.Join(s.dir, dir)
	}
	// PreToolUse hooks come before the prompt, as in Claude Code, so a guard blocks without asking.
	if outcome, err := s.dispatch(ctx, hooks.PreToolUse, dir, req.Cmd, nil); err != nil || outcome.Result.Decision == hooks.Deny {
		if err == nil {
			err = errors.New(cmp.Or(outcome.Result.Message, "blocked by a hook"))
		}
		return ExecResult{}, err
	}
	if err := s.permit(ctx, call, req.Cmd, false); err != nil {
		return ExecResult{}, err
	}
	result, err = RunCommand(ctx, s.client.Terminals, dir, s.env, req)
	if err == nil {
		_, _ = s.dispatch(ctx, hooks.PostToolUse, dir, req.Cmd, &result)
	}
	return result, err
}

// dispatch runs the staged hooks of event for a Bash-shaped tool call; nobody's hooks allow it.
func (s *chatShell) dispatch(ctx context.Context, event hooks.Event, dir, command string, result *ExecResult) (hooks.DispatchOutcome, error) {
	if s.hooks == nil {
		return hooks.DispatchOutcome{}, nil
	}
	input := map[string]any{"hook_event_name": event, "session_id": s.session, "cwd": dir, "tool_name": "Bash", "tool_input": map[string]string{"command": command}}
	if result != nil {
		input["tool_response"] = map[string]any{"output": result.Output, "exit_code": result.ExitCode}
	}
	stdin, err := json.Marshal(input)
	if err != nil {
		return hooks.DispatchOutcome{}, err
	}
	return hooks.Dispatch(ctx, hooks.DispatchArgs{Renderer: s.hooks, Event: event, SpecsDirectory: s.specs, Stdin: stdin})
}
