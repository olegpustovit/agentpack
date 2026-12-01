package network

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"os/exec"
	"runtime"
	"time"

	"github.com/olegpustovit/agentpack/internal/acp"
)

// ExecRequest is one code-mode shell command. Cell names the execute cell that ran it.
// Machine and Project are for a command on another machine: the name its chat row and prompt
// show, and the base name of the chat's folder, which finds the same project there.
type ExecRequest struct {
	Cmd       string `json:"cmd"`
	Cwd       string `json:"cwd,omitempty"`
	TimeoutMS int    `json:"timeout_ms,omitempty"`
	Node      string `json:"node,omitempty"`
	Cell      string `json:"cell,omitempty"`
	Machine   string `json:"machine,omitempty"`
	Project   string `json:"project,omitempty"`
}

// ExecResult is a finished command: stdout and stderr interleaved, as a terminal shows them.
type ExecResult struct {
	ExitCode  int    `json:"exit_code"`
	Output    string `json:"output"`
	Truncated bool   `json:"truncated"`
}

// CellToolStart opens a row for a catalog tool dispatched by a script.
type CellToolStart struct {
	Cell  string          `json:"cell"`
	Title string          `json:"title"`
	Input json.RawMessage `json:"input"`
}

// ExecFinish ends a script's row with its result or the error that stopped it.
type ExecFinish struct {
	Call   string     `json:"call"`
	Cell   string     `json:"cell,omitempty"`
	Result ExecResult `json:"result"`
	Error  string     `json:"error,omitempty"`
}

// ExecLoggedOutputLimit bounds a row independently of the tool result.
// shortcut: the row keeps the last 64 KiB; raise it when a row needs more.
const ExecLoggedOutputLimit = 64 << 10

const (
	shellOutputLimit    = 1 << 20
	defaultShellTimeout = 10 * time.Minute
	maxShellTimeout     = 30 * time.Minute
)

// ErrShellWindows is why sh does nothing on Windows: ACP terminals are stubbed there.
// shortcut: no Windows shell yet, pick PowerShell or Git Bash as Claude Code does once terminals run there.
var ErrShellWindows = errors.New("sh is not supported on Windows yet")

// RunCommand runs req.Cmd to its end in dir with env (nil: this process's), through bash, or sh
// where there is no bash. The command and its children are one process group, killed when ctx
// ends or the timeout (10 minutes, at most 30) passes. A failing command is a result, not an error.
func RunCommand(ctx context.Context, pool *acp.TerminalPool, dir string, env []string, req ExecRequest) (ExecResult, error) {
	if runtime.GOOS == "windows" {
		return ExecResult{}, ErrShellWindows
	}
	timeout := defaultShellTimeout
	if req.TimeoutMS > 0 {
		timeout = min(time.Duration(req.TimeoutMS)*time.Millisecond, maxShellTimeout)
	}
	ctx, cancel := context.WithTimeout(ctx, timeout)
	defer cancel()
	shell := "sh"
	if path, err := exec.LookPath("bash"); err == nil {
		shell = path
	}
	command := exec.Command(shell, "-c", req.Cmd)
	command.Dir, command.Env = dir, env
	code, output, truncated, err := pool.Run(ctx, command, shellOutputLimit)
	if errors.Is(err, context.DeadlineExceeded) {
		return ExecResult{}, fmt.Errorf("command timed out after %s", timeout)
	}
	return ExecResult{ExitCode: code, Output: output, Truncated: truncated}, err
}
