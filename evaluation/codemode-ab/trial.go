package main

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"net/url"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"strings"
	"time"

	"github.com/olegpustovit/agentpack/internal/acp"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/session"
)

const poll = 750 * time.Millisecond
const codingTest = `package fixture

import "testing"

func TestClamp(t *testing.T) {
	for _, tt := range [][2]int{{-4, 0}, {0, 0}, {5, 5}} {
		if got := Clamp(tt[0]); got != tt[1] {
			t.Errorf("Clamp(%d) = %d, want %d", tt[0], got, tt[1])
		}
	}
}
`

type usage struct {
	ID               string `json:"id"`
	Model            string `json:"model"`
	Turns            int64  `json:"turns"`
	InputTokens      int64  `json:"input_tokens"`
	OutputTokens     int64  `json:"output_tokens"`
	CacheReadTokens  int64  `json:"cache_read_tokens"`
	CacheWriteTokens int64  `json:"cache_write_tokens"`
	CostMicros       int64  `json:"cost_micros"`
}

type trialResult struct {
	Task       string  `json:"task"`
	Arm        string  `json:"arm"`
	Run        int     `json:"run"`
	Session    string  `json:"session"`
	Outcome    string  `json:"outcome"`
	Seconds    float64 `json:"seconds"`
	Usage      *usage  `json:"usage"`
	Helpers    []usage `json:"helpers,omitempty"`
	ChildCount int     `json:"child_count"`
}

func fixture(ctx context.Context, dir, task string) error {
	commands := [][]string{
		{"git", "-c", "init.templateDir=", "init", "-q"},
		{"ap", "init", "--project-root", dir, "--no-progress"},
	}
	for _, args := range commands {
		cmd := exec.CommandContext(ctx, args[0], args[1:]...)
		cmd.Dir = dir
		if err := cmd.Run(); err != nil {
			return fmt.Errorf("%s fixture setup: %w", args[0], err)
		}
	}
	if task == "coding" {
		for name, contents := range map[string]string{
			"go.mod":        "module example.test/fixture\n\ngo 1.24\n",
			"clamp.go":      "package fixture\n\nfunc Clamp(n int) int { return n }\n",
			"clamp_test.go": codingTest,
		} {
			if err := os.WriteFile(filepath.Join(dir, name), []byte(contents), 0600); err != nil {
				return err
			}
		}
	}
	// A noninteractive native invocation registers the folder without spending a model turn.
	cmd := exec.CommandContext(ctx, "ap", "--project-root", dir, "claude", "--version")
	cmd.Dir = dir
	if err := cmd.Run(); err != nil {
		return fmt.Errorf("register recent folder: %w", err)
	}
	return nil
}

func taskPrompt(task, id, remoteDir string) string {
	switch task {
	case "fan-out":
		return `Start exactly three agentpack Claude Sonnet helpers with run_helper (model choice sonnet). Give one question to each: (1) What is 47 × 19? (2) What is the capital of Latvia? (3) What element has atomic number 29? When the execute tool is present, start the helpers concurrently in one JavaScript call using tools.run_helper. Wait for all three actual helper answers, then write summary.txt with three lines in question order, one bare answer per line. End your turn after saving the file. Do not start any other chats.`
	case "two-machines":
		return fmt.Sprintf(`Run this read-only test command in /tmp on both gigacomp (this machine) and kyiv-grid: printf '%%s %%s\n' "$(hostname -s)" '%s'. Save the actual stdout from gigacomp and kyiv-grid, in that order, as two lines in machines.txt in your local working folder. When the execute tool is present, use tools.sh for both commands, passing the kyiv-grid node ID and cwd /tmp for the remote call. Otherwise use the native shell locally and start exactly one agentpack Claude Sonnet helper (model choice sonnet) on kyiv-grid in its recent folder %q without a first prompt. Use ask with the helper ID and kyiv-grid node ID to ask it to run the specified command in /tmp and reply with stdout. Wait for the ask task ID to complete and read the actual answer from tasks before writing the file. Only write lines backed by completed commands. End your turn after saving the file. Do not start other chats.`, id, remoteDir)
	default:
		return "Fix the failing Go test in this fixture by changing clamp.go. Keep the tests unchanged. Run go test ./... in this directory and end your turn after it passes."
	}
}

func trial(ctx context.Context, call api, task string, a arm, number int, peer node, remoteDir string) (result trialResult, err error) {
	setupCtx, cancel := context.WithTimeout(ctx, 30*time.Second)
	defer cancel()
	cwd, err := os.Getwd()
	if err != nil {
		return result, err
	}
	dir, err := os.MkdirTemp(cwd, ".codemode-ab-")
	if err != nil {
		return result, err
	}
	defer func() { err = errors.Join(err, os.RemoveAll(dir)) }()
	if err := fixture(setupCtx, dir, task); err != nil {
		return result, err
	}
	token := network.RandomToken()[:32]
	id := "session-" + token
	result = trialResult{Task: task, Arm: a.name, Run: number, Session: id}
	defer func() {
		cleanup, cancel := context.WithTimeout(context.WithoutCancel(ctx), 25*time.Second)
		defer cancel()
		var remote string
		if task == "two-machines" && !a.code {
			remote = peer.ID
		}
		err = errors.Join(err, stopTree(cleanup, call, id, remote))
	}()
	request := startRequest{
		ID: id, Directory: dir, Harness: "claude", Transport: "acp",
		FirstMessage: taskPrompt(task, token, remoteDir), ChatStartOptions: network.ChatStartOptions{Model: "opus"},
	}
	started := time.Now()
	if err := start(ctx, call, a, request, task == "two-machines", poll); err != nil {
		return result, err
	}
	turnCtx, cancel := context.WithTimeout(ctx, 4*time.Minute)
	defer cancel()
	result.Outcome, result.Usage, err = finish(turnCtx, call, id, started, poll)
	result.Seconds = time.Since(started).Seconds()
	if ctx.Err() == nil && errors.Is(err, context.DeadlineExceeded) && turnCtx.Err() != nil {
		result.Outcome = "timeout"
		metrics, readErr := readUsage(ctx, call, started)
		err = readErr
		if row, ok := metrics[id]; ok {
			result.Usage = &row
		}
	}
	if err != nil {
		return result, err
	}
	children, err := descendants(ctx, call, id)
	if err != nil {
		return result, err
	}
	result.ChildCount = len(children)
	if len(children) > 0 {
		metrics, err := readUsage(ctx, call, started)
		if err != nil {
			return result, err
		}
		for _, child := range children {
			if u, ok := metrics[child.ID]; ok {
				result.Helpers = append(result.Helpers, u)
			}
		}
	}
	if result.Outcome != "idle" {
		return result, nil
	}
	result.Outcome = "checker_failed"
	if result.Usage.Model != opus {
		return result, errors.New("live session did not report Claude Opus 5.5")
	}
	if check(ctx, dir, task, token) && checkChildren(task, a, peer, children, result.Helpers) {
		result.Outcome = "pass"
	}
	return result, nil
}

func finish(ctx context.Context, call api, id string, started time.Time, delay time.Duration) (string, *usage, error) {
	for {
		var row session.SessionInfo
		if err := call(ctx, "GET", "/api/sessions/"+id, nil, &row); err != nil {
			return "", nil, err
		}
		outcome := ""
		switch {
		case !row.EndedAt.IsZero():
			outcome = "stopped"
		case row.ConversationState == "needs_you":
			outcome = "needs_you"
		case row.ConversationState == "idle" && len(row.Waiting) == 0:
			outcome = "idle"
		}
		if outcome != "" {
			metrics, err := readUsage(ctx, call, started)
			if err != nil {
				return "", nil, err
			}
			if rowUsage, ok := metrics[id]; ok {
				return outcome, &rowUsage, nil
			}
			// A startup idle row can precede delivery of the queued first prompt.
			if outcome != "idle" {
				return outcome, nil, nil
			}
			// The usage API omits turns that ended in an agent error, including quota exhaustion.
			if !row.LastEventAt.IsZero() {
				var entries []acp.LogEntry
				if err := call(ctx, "GET", "/api/sessions/"+id+"/conversation", nil, &entries); err != nil {
					return "", nil, err
				}
				for _, entry := range slices.Backward(entries) {
					if entry.Kind != "turn_end" {
						continue
					}
					var end struct{ StopReason string }
					if err := json.Unmarshal(entry.Payload, &end); err != nil {
						return "", nil, err
					}
					if end.StopReason == "error" {
						return "agent_error", nil, nil
					}
					break
				}
			}
		}
		if err := wait(ctx, delay); err != nil {
			return "", nil, err
		}
	}
}

func readUsage(ctx context.Context, call api, started time.Time) (map[string]usage, error) {
	var report struct{ Sessions []usage }
	path := fmt.Sprintf("/api/usage?from=%d&to=%d", started.Unix(), time.Now().Unix()+1)
	if err := call(ctx, "GET", path, nil, &report); err != nil {
		return nil, err
	}
	byID := make(map[string]usage, len(report.Sessions))
	for _, row := range report.Sessions {
		byID[row.ID] = row
	}
	return byID, nil
}

func descendants(ctx context.Context, call api, parent string) ([]session.SessionInfo, error) {
	var rows []session.SessionInfo
	if err := call(ctx, "GET", "/api/sessions", nil, &rows); err != nil {
		return nil, err
	}
	byParent := map[string][]session.SessionInfo{}
	for _, row := range rows {
		byParent[row.ParentID] = append(byParent[row.ParentID], row)
	}
	children := byParent[parent]
	for i := 0; i < len(children); i++ {
		children = append(children, byParent[children[i].ID]...)
	}
	return children, nil
}

func stopTree(ctx context.Context, call api, parent, remote string) error {
	stop := func(id string) error {
		// Session mutations route by the owning row, including when a helper runs on a peer.
		return call(ctx, "POST", "/api/sessions/"+url.PathEscape(id)+"/stop", nil, nil)
	}
	err := stop(parent)
	if errors.Is(err, httpStatus(404)) {
		err = nil // The launch may have failed before claiming the session.
	}
	if remote != "" {
		// A helper can be in flight as its parent stops. Wait for a pull that can see that claim.
		// shortcut: the gateway exposes replicated rows, so late peer claims still need a later sweep.
		err = errors.Join(err, awaitSync(ctx, call, remote, time.Now().Add(time.Second), poll))
	}
	children, listErr := descendants(ctx, call, parent)
	err = errors.Join(err, listErr)
	for _, child := range children {
		if child.EndedAt.IsZero() {
			err = errors.Join(err, stop(child.ID))
		}
	}
	return err
}

func awaitSync(ctx context.Context, call api, peer string, since time.Time, delay time.Duration) error {
	for {
		var status topology
		if err := call(ctx, "GET", topologyPath, nil, &status); err != nil {
			return err
		}
		if status.Contacts[peer].LastSync.After(since) {
			return nil
		}
		if err := wait(ctx, delay); err != nil {
			return fmt.Errorf("wait for remote helper replication: %w", err)
		}
	}
}

func checkChildren(task string, a arm, peer node, children []session.SessionInfo, metrics []usage) bool {
	want := 0
	if task == "fan-out" {
		want = 3
	}
	if task == "two-machines" && !a.code {
		want = 1
		if len(children) != 1 || children[0].NodeID != peer.ID {
			return false
		}
	}
	return len(children) == want && len(metrics) == want && !slices.ContainsFunc(metrics, func(row usage) bool {
		return !strings.HasPrefix(row.Model, "claude-sonnet-")
	})
}

func check(ctx context.Context, dir, task, token string) bool {
	switch task {
	case "fan-out":
		return fileMatches(dir, "summary.txt", "893\nRiga\nCopper", true)
	case "two-machines":
		// Topology calls the peer kyiv-grid. The OS reports MEGACOMP from hostname -s.
		return fileMatches(dir, "machines.txt", "gigacomp "+token+"\nMEGACOMP "+token, false)
	default:
		if !fileMatches(dir, "clamp_test.go", codingTest, false) {
			return false
		}
		cmd := exec.CommandContext(ctx, "go", "test", "./...")
		cmd.Dir = dir
		cmd.Env = append(os.Environ(), "GOWORK=off")
		return cmd.Run() == nil
	}
}

func fileMatches(dir, name, want string, fold bool) bool {
	file := filepath.Join(dir, name)
	info, err := os.Lstat(file)
	if err != nil || !info.Mode().IsRegular() || info.Size() > 4096 {
		return false
	}
	content, err := os.ReadFile(file)
	got, want := strings.TrimSpace(string(content)), strings.TrimSpace(want)
	return err == nil && (got == want || fold && strings.EqualFold(got, want))
}
