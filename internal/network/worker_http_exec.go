package network

import (
	"context"
	"crypto/rand"
	"encoding/base64"
	"encoding/hex"
	"encoding/json"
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
	client                 *acp.HarnessClient
	env                    []string
	dir                    string
	life                   context.Context
	staged                 commandHooks
	secretsHome, sessionID string
}

// newChatShell is the shell of a chat whose agent runs launchCtx's staging with env.
func newChatShell(life context.Context, client *acp.HarnessClient, env []string, launch WorkerLaunch, launchCtx base.LaunchContext, target base.Target) *chatShell {
	staged, _ := stagedCommandHooks(base.StageContext{
		ProjectRoot: launchCtx.ProjectRoot, WorkspaceRoot: launchCtx.WorkspaceRoot, Mode: launchCtx.Mode, LaunchTarget: &target,
	}, target, launch.Session.ID)
	return &chatShell{client: client, env: env, dir: launchCtx.WorkspaceRoot, life: life, staged: staged, secretsHome: launch.secretsHome, sessionID: launch.Session.ID}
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
				event.Status = http.StatusConflict
				event.Fail(errors.New("chat agent is not running"))
				http.Error(w, "Code-mode shell is unavailable. Restart the chat and try again.", http.StatusConflict)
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
	serve("/exec/script", func(_ context.Context, shell *chatShell, r *http.Request, w http.ResponseWriter) (any, error) {
		var update CellScriptUpdate
		// The MCP request allows 1 MiB. JSON may re-encode each source byte as six bytes.
		if !ReadJSONLimit(w, r, &update, 7<<20) {
			return nil, errBadExec
		}
		return map[string]bool{"done": true}, shell.logScript(update)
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

func (s *chatShell) logScript(update CellScriptUpdate) error {
	if id, err := hex.DecodeString(update.CellID); err != nil || len(id) != 8 {
		return errors.New("invalid script cell ID")
	}
	call := sdkacp.ToolCallId(acp.ScriptCallPrefix + update.CellID)
	if update.Code != nil {
		// shortcut: keep very large source on the harness row until both rows can share it.
		// Sixfold JSON escaping must still fit the conversation's replay buffer.
		var input map[string]string
		if len(*update.Code) <= 512<<10 {
			input = map[string]string{"code": *update.Code}
		}
		s.client.LogCellUpdate(sdkacp.StartToolCall(call, "execute",
			sdkacp.WithStartKind(sdkacp.ToolKindOther), sdkacp.WithStartStatus(sdkacp.ToolCallStatusInProgress),
			sdkacp.WithStartRawInput(input)), "")
		return nil
	}
	var result struct {
		CellID  string `json:"cell_id"`
		Running bool   `json:"running"`
		Error   string `json:"error"`
	}
	if err := json.Unmarshal(update.Result, &result); err != nil || result.CellID != update.CellID {
		return errors.New("invalid script cell result")
	}
	status := sdkacp.ToolCallStatusCompleted
	if result.Running {
		status = sdkacp.ToolCallStatusInProgress
	} else if result.Error != "" {
		status = sdkacp.ToolCallStatusFailed
	}
	var content []sdkacp.ToolCallContent
	for _, image := range update.Images {
		content = append(content, sdkacp.ToolContent(sdkacp.ImageBlock(base64.StdEncoding.EncodeToString(image.Data), image.MIMEType)))
	}
	s.client.LogCellUpdate(sdkacp.UpdateToolCall(call, sdkacp.WithUpdateTitle("execute"),
		sdkacp.WithUpdateStatus(status), sdkacp.WithUpdateRawOutput(update.Result), sdkacp.WithUpdateContent(content)), "")
	return nil
}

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

// ask logs the row of a command for another machine and asks the chat. Bypass answers it, as it
// does for a helper the chat could start on that machine; "Commands on other machines" gates it.
func (s *chatShell) ask(ctx context.Context, req ExecRequest) (string, error) {
	call := s.begin(req.Machine+": "+req.Cmd, req.Cell, "sh-", sdkacp.ToolKindExecute, map[string]string{"command": req.Cmd})
	if err := s.permit(ctx, call, req.Machine+": "+req.Cmd); err != nil {
		s.finish(call, req.Cell, ExecLogResult{}, err)
		return "", err
	}
	return call, nil
}

func (s *chatShell) permit(ctx context.Context, call, title string) error {
	allowed, err := s.client.AskCommand(ctx, call, title)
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
	if req.File != nil {
		return s.runFile(ctx, dir, req)
	}
	call := s.begin(req.Cmd, req.Cell, "sh-", sdkacp.ToolKindExecute, map[string]string{"command": req.Cmd})
	defer func() { s.finish(call, req.Cell, result.ForLog(), err) }()
	// PreToolUse hooks come before the prompt, as in Claude Code, so a guard blocks without asking.
	if err := s.staged.pre(ctx, dir, req); err != nil {
		return ExecResult{}, err
	}
	if err := s.permit(ctx, call, req.Cmd); err != nil {
		return ExecResult{}, err
	}
	env := s.env
	if s.secretsHome != "" {
		git, err := requestAgentEnvironment(ctx, s.secretsHome, s.sessionID, "?git=1")
		if err != nil {
			return ExecResult{}, errors.New("could not read this chat's Git identity")
		}
		if len(git) != 0 {
			env = markSessionEnv(env, append(append([]string(nil), env...), git...))
		}
	}
	return s.staged.run(ctx, dir, env, req)
}

// runFile is a code mode file tool on the chat's machine. Changes ask like the agent's own edits
// (bypass answers them) and log a diff, so the chat shows and reviews them as native edits.
func (s *chatShell) runFile(ctx context.Context, dir string, req ExecRequest) (result ExecResult, err error) {
	op := *req.File
	kind := sdkacp.ToolKindRead
	if op.Mutates() {
		kind = sdkacp.ToolKindEdit
	}
	call := s.begin(op.Title(), req.Cell, "file-", kind, op)
	var changes []FileChange
	defer func() {
		status := sdkacp.ToolCallStatusCompleted
		var content []sdkacp.ToolCallContent
		for _, change := range changes {
			content = append(content, sdkacp.ToolDiffContent(change.Path, change.New, change.Old))
		}
		if err != nil {
			status = sdkacp.ToolCallStatusFailed
			content = append(content, sdkacp.ToolContent(sdkacp.TextBlock(err.Error())))
		}
		s.client.LogCellUpdate(sdkacp.UpdateToolCall(sdkacp.ToolCallId(call), sdkacp.WithUpdateStatus(status), sdkacp.WithUpdateContent(content)), req.Cell)
	}()
	if err := s.staged.pre(ctx, dir, req); err != nil {
		return ExecResult{}, err
	}
	if op.Mutates() {
		if err := s.permit(ctx, call, op.Title()); err != nil {
			return ExecResult{}, err
		}
	}
	result, changes, err = s.staged.runWithChanges(ctx, dir, s.env, req)
	return result, err
}
