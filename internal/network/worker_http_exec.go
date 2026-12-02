package network

import (
	"context"
	"crypto/rand"
	"errors"
	"net/http"
	"path/filepath"

	sdkacp "github.com/coder/acp-go-sdk"
	"github.com/olegpustovit/agentpack/internal/acp"
	base "github.com/olegpustovit/agentpack/internal/harness"
)

// chatShell is what code mode's sh needs from a chat's running agent: the client that logs and asks
// for it, the agent's environment, and the staged hooks of its harness (none for Grok).
type chatShell struct {
	client *acp.HarnessClient
	env    []string
	dir    string
	life   context.Context
	staged commandHooks
}

// newChatShell is the shell of a chat whose agent runs launchCtx's staging with env.
func newChatShell(life context.Context, client *acp.HarnessClient, env []string, launch WorkerLaunch, launchCtx base.LaunchContext, target base.Target) *chatShell {
	staged, _ := stagedCommandHooks(base.StageContext{
		ProjectRoot: launchCtx.ProjectRoot, WorkspaceRoot: launchCtx.WorkspaceRoot, Mode: launchCtx.Mode, LaunchTarget: &target,
	}, target, launch.Session.ID)
	return &chatShell{client: client, env: env, dir: launchCtx.WorkspaceRoot, life: life, staged: staged}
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
			if shell == nil || shell.life.Err() != nil {
				event.Fail(errors.New("chat agent is not running"))
				http.Error(w, "the chat's agent is not running", http.StatusConflict)
				return
			}
			ctx, cancel := context.WithCancel(r.Context())
			defer cancel()
			stop := context.AfterFunc(shell.life, cancel)
			defer stop()
			result, err := call(ctx, shell, r, w)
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
func (s *chatShell) finish(call, cell string, result ExecLogResult, err error) {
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
		s.finish(call, req.Cell, ExecLogResult{}, err)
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
	dir := req.Cwd
	if dir == "" || !filepath.IsAbs(dir) {
		dir = filepath.Join(s.dir, dir)
	}
	call := s.begin(req.Cmd, req.Cell, "sh-", sdkacp.ToolKindExecute, map[string]string{"command": req.Cmd})
	defer func() { s.finish(call, req.Cell, result.ForLog(), err) }()
	// PreToolUse hooks come before the prompt, as in Claude Code, so a guard blocks without asking.
	if err := s.staged.pre(ctx, dir, req.Cmd); err != nil {
		return ExecResult{}, err
	}
	if err := s.permit(ctx, call, req.Cmd, false); err != nil {
		return ExecResult{}, err
	}
	return s.staged.run(ctx, dir, s.env, req)
}
