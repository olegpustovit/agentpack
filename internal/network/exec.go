package network

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"os/exec"
	"slices"
	"strings"
	"sync"
	"time"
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
	// File runs a file tool in place of Cmd, which then only titles the row.
	File *FileOp `json:"file,omitempty"`
}

// ExecResult keeps a bounded tail of each stream and a legacy combined tail.
type ExecResult struct {
	ExitCode  int    `json:"exit_code"`
	Output    string `json:"output"`
	Stdout    string `json:"stdout"`
	Stderr    string `json:"stderr"`
	Truncated bool   `json:"truncated"`
}

// CellToolStart opens a row for a catalog tool dispatched by a script.
type CellToolStart struct {
	Cell  string          `json:"cell"`
	Title string          `json:"title"`
	Input json.RawMessage `json:"input"`
}

// CellScriptUpdate records the execute call itself, outside the harness's MCP response.
type CellScriptUpdate struct {
	CellID string            `json:"cell_id"`
	Code   *string           `json:"code,omitempty"`
	Result json.RawMessage   `json:"result,omitempty"`
	Images []CellScriptImage `json:"images,omitempty"`
}

type CellScriptImage struct {
	Data     []byte `json:"data"`
	MIMEType string `json:"mime_type"`
}

// ExecFinish ends a script's row with its result or the error that stopped it.
type ExecFinish struct {
	Call   string        `json:"call"`
	Cell   string        `json:"cell,omitempty"`
	Result ExecLogResult `json:"result"`
	Error  string        `json:"error,omitempty"`
}

// ExecLogResult keeps the worker's existing /exec/done wire shape.
type ExecLogResult struct {
	ExitCode  int    `json:"exit_code"`
	Output    string `json:"output"`
	Truncated bool   `json:"truncated"`
}

func (r ExecResult) ForLog() ExecLogResult {
	return ExecLogResult{ExitCode: r.ExitCode, Output: r.Output[max(0, len(r.Output)-ExecLoggedOutputLimit):], Truncated: r.Truncated}
}

// ExecLoggedOutputLimit bounds a row independently of the tool result.
// shortcut: the row keeps the last 64 KiB; raise it when a row needs more.
const ExecLoggedOutputLimit = 64 << 10

const (
	ShellOutputLimit    = 1 << 20
	defaultShellTimeout = 10 * time.Minute
	maxShellTimeout     = 30 * time.Minute
)

// RunCommand runs the shell in dir with env (nil inherits this process's).
// A nonzero exit is a result. Cancellation terminates the process tree.
func RunCommand(ctx context.Context, dir string, env []string, req ExecRequest) (ExecResult, error) {
	timeout := defaultShellTimeout
	if req.TimeoutMS > 0 {
		timeout = time.Duration(min(req.TimeoutMS, int(maxShellTimeout/time.Millisecond))) * time.Millisecond
	}
	ctx, cancel := context.WithTimeout(ctx, timeout)
	defer cancel()
	if err := ctx.Err(); err != nil {
		return ExecResult{}, err
	}
	command := shellCommand(req.Cmd)
	command.Dir, command.Env = dir, env
	// Only mask what agentpack supplied: the Git identity's token and Vault variables. Other commands
	// may intentionally use their own environment and output.
	marked := func(marker, name string) bool {
		return slices.ContainsFunc(env, func(entry string) bool {
			names, ok := strings.CutPrefix(entry, marker+"=")
			return ok && slices.Contains(strings.Split(names, ","), name)
		})
	}
	var secrets []string
	for _, entry := range env {
		if key, value, ok := strings.Cut(entry, "="); ok && value != "" &&
			(strings.EqualFold(key, "GH_TOKEN") && marked(sharedEnvMarker, "GH_TOKEN") || marked(maskedEnvMarker, key)) {
			secrets = append(secrets, value)
		}
	}
	// A process outside the group may still hold a pipe open after the shell exits.
	command.WaitDelay = 250 * time.Millisecond
	var mu sync.Mutex
	var stdout, stderr, combined shellTail
	command.Stdout = shellWriter{&mu, &stdout, &combined}
	command.Stderr = shellWriter{&mu, &stderr, &combined}
	kill, err := startShell(command)
	if err != nil {
		return ExecResult{}, fmt.Errorf("start shell: %w", err)
	}
	kill = sync.OnceFunc(kill)
	defer kill()
	done := make(chan error, 1)
	go func() { done <- command.Wait() }()
	select {
	case err = <-done:
	case <-ctx.Done():
		kill()
		<-done
	}
	if err := ctx.Err(); err != nil {
		if errors.Is(err, context.DeadlineExceeded) {
			return ExecResult{}, fmt.Errorf("command timed out after %s", timeout)
		}
		return ExecResult{}, err
	}
	var exit *exec.ExitError
	cut := errors.Is(err, exec.ErrWaitDelay)
	if err != nil && !cut && !errors.As(err, &exit) {
		return ExecResult{}, fmt.Errorf("wait for shell: %w", err)
	}
	result := ExecResult{
		ExitCode: command.ProcessState.ExitCode(),
		Output:   combined.tail(), Stdout: stdout.tail(), Stderr: stderr.tail(),
		Truncated: cut || len(combined.data) > ShellOutputLimit,
	}
	for _, secret := range secrets {
		result.Output = strings.ReplaceAll(result.Output, secret, "[redacted]")
		result.Stdout = strings.ReplaceAll(result.Stdout, secret, "[redacted]")
		result.Stderr = strings.ReplaceAll(result.Stderr, secret, "[redacted]")
	}
	return result, nil
}

// shellWriter records the order in which the two pipes are read for legacy consumers.
type shellWriter struct {
	mu               *sync.Mutex
	stream, combined *shellTail
}

func (w shellWriter) Write(p []byte) (int, error) {
	w.mu.Lock()
	defer w.mu.Unlock()
	w.stream.append(p)
	w.combined.append(p)
	return len(p), nil
}

type shellTail struct{ data []byte }

func (t *shellTail) append(p []byte) {
	p = p[max(0, len(p)-ShellOutputLimit-1):]
	if len(t.data)+len(p) > 2*ShellOutputLimit {
		t.data = t.data[:copy(t.data, t.data[len(t.data)-ShellOutputLimit:])]
	}
	t.data = append(t.data, p...)
}

func (t *shellTail) tail() string {
	return string(t.data[max(0, len(t.data)-ShellOutputLimit):])
}
