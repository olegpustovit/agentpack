package network

import (
	"bytes"
	"context"
	"fmt"
	"io"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"time"

	"github.com/olegpustovit/agentpack/internal/native"
	"github.com/olegpustovit/agentpack/internal/paths"
)

// GitTimeout bounds ordinary project Git commands.
const GitTimeout = 15 * time.Second

type gitError struct {
	args   string
	stderr string
	err    error
}

func (e *gitError) Error() string {
	if e.stderr != "" {
		return e.stderr
	}
	return fmt.Sprintf("git %s: %v", e.args, e.err)
}
func (e *gitError) Unwrap() error { return e.err }

var worktreeGitSlots = make(chan struct{}, 8)

// RunGit runs git in dir with the machine's own credentials and never prompts. The error carries
// git's first stderr lines, which never include credentials: git redacts them from URLs.
func RunGit(ctx context.Context, timeout time.Duration, dir string, args ...string) (string, error) {
	return RunGitEnv(ctx, timeout, dir, nil, args...)
}

// RunGitEnv is RunGit with extra environment variables (for a temporary GIT_INDEX_FILE).
func RunGitEnv(ctx context.Context, timeout time.Duration, dir string, env []string, args ...string) (string, error) {
	return RunGitInput(ctx, timeout, dir, env, nil, args...)
}

func RunGitInput(ctx context.Context, timeout time.Duration, dir string, env []string, input io.Reader, args ...string) (string, error) {
	var output bytes.Buffer
	err := RunGitIO(ctx, timeout, dir, env, input, &output, args...)
	return output.String(), err
}

func RunGitIO(ctx context.Context, timeout time.Duration, dir string, env []string, input io.Reader, output io.Writer, args ...string) error {
	return runGitIO(ctx, timeout, dir, env, input, output, gitRemoteAuth{}, args...)
}

type gitRemoteAuth struct {
	token            native.GitHubToken
	remote, expected string
}

// RunGitHub runs a Git operation with an account token scoped to the expected remote host.
func RunGitHub(ctx context.Context, timeout time.Duration, dir string, token native.GitHubToken, remote, expected string, args ...string) error {
	return runGitIO(ctx, timeout, dir, nil, nil, io.Discard, gitRemoteAuth{token: token, remote: remote, expected: expected}, args...)
}

func runGitIO(ctx context.Context, timeout time.Duration, dir string, env []string, input io.Reader, output io.Writer, auth gitRemoteAuth, args ...string) error {
	ctx, cancel := context.WithTimeout(ctx, timeout)
	defer cancel()
	select {
	case worktreeGitSlots <- struct{}{}:
		defer func() { <-worktreeGitSlots }()
	case <-ctx.Done():
		return ctx.Err()
	}
	exe, err := paths.LookPathForBackground("git")
	if err != nil {
		return err
	}
	command := exec.CommandContext(ctx, exe, append([]string{"-C", dir}, args...)...)
	command.Env = append(append(os.Environ(), "GIT_TERMINAL_PROMPT=0", "LC_ALL=C"), env...)
	// A killed git can leave a child (an LFS filter, a hook) holding its pipes open.
	command.WaitDelay = 5 * time.Second
	var stderr bytes.Buffer
	command.Stderr = &stderr
	command.Stdin = input
	command.Stdout = output
	if err := auth.token.RunGit(command, auth.remote, auth.expected); err != nil {
		message := strings.TrimSpace(auth.token.Redact(stderr.String()))
		if len(message) > 600 {
			message = message[:600]
		}
		return &gitError{args: strings.Join(args, " "), stderr: message, err: err}
	}
	return nil
}

func GitLine(ctx context.Context, dir string, args ...string) (string, error) {
	out, err := RunGit(ctx, GitTimeout, dir, args...)
	return strings.TrimSpace(out), err
}

func GitLineEnv(ctx context.Context, dir string, env []string, args ...string) (string, error) {
	out, err := RunGitEnv(ctx, GitTimeout, dir, env, args...)
	return strings.TrimSpace(out), err
}

type WorktreeEntry struct {
	Path     string
	Branch   string
	Bare     bool
	Prunable bool
}

func ListWorktrees(ctx context.Context, main string) ([]WorktreeEntry, error) {
	out, err := RunGit(ctx, GitTimeout, main, "worktree", "list", "--porcelain", "-z")
	if err != nil {
		return nil, err
	}
	var entries []WorktreeEntry
	for block := range strings.SplitSeq(out, "\x00\x00") {
		var entry WorktreeEntry
		for line := range strings.SplitSeq(block, "\x00") {
			if path, ok := strings.CutPrefix(line, "worktree "); ok {
				entry.Path = filepath.Clean(path)
			} else if branch, ok := strings.CutPrefix(line, "branch "); ok {
				entry.Branch = strings.TrimPrefix(branch, "refs/heads/")
			} else if line == "bare" {
				entry.Bare = true
			} else if line == "prunable" || strings.HasPrefix(line, "prunable ") {
				entry.Prunable = true
			}
		}
		if entry.Path != "" {
			entries = append(entries, entry)
		}
	}
	return entries, nil
}
