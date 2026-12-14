// Command codemode-ab runs the C6 comparison against the local agentpack gateway.
package main

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"flag"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"os"
	"os/exec"
	"os/signal"
	"path/filepath"
	"strings"
	"syscall"
	"time"

	"github.com/Masterminds/semver/v3"
	"github.com/gofrs/flock"
	"github.com/olegpustovit/agentpack/internal/acp"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/paths"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state"
)

const opus = "claude-opus-5-5"

// harnessName is the parent chat's harness; helpers stay Claude Sonnet.
var harnessName = "claude"

// modelName overrides the harness default model when set.
var modelName string

const minimum = "0.14.5-dev.410"
const defaultsPath = "/api/agents/defaults"

type api func(context.Context, string, string, any, any) error

type httpStatus int

func (s httpStatus) Error() string { return fmt.Sprintf("HTTP %d", s) }

func gatewayAPI(home string) api {
	return func(ctx context.Context, method, path string, input, output any) error {
		node, err := network.LoadNode(home)
		if err != nil {
			return err
		}
		var body io.Reader
		if input != nil {
			data, err := json.Marshal(input)
			if err != nil {
				return err
			}
			body = bytes.NewReader(data)
		}
		response, err := network.LocalRequest(ctx, network.WorkerRecord{Address: node.Address, Secret: node.Secret}, method, path, "", 3*time.Second, body)
		if err != nil {
			return err
		}
		defer response.Body.Close()
		if response.StatusCode != http.StatusOK {
			return fmt.Errorf("%s %s: %w", method, path, httpStatus(response.StatusCode))
		}
		if output == nil {
			return nil
		}
		decoder := json.NewDecoder(io.LimitReader(response.Body, 32<<20))
		if entries, ok := output.(*[]acp.LogEntry); ok {
			for decoder.More() {
				var entry acp.LogEntry
				if err := decoder.Decode(&entry); err != nil {
					return err
				}
				*entries = append(*entries, entry)
			}
			return nil
		}
		return decoder.Decode(output)
	}
}

type node struct {
	ID, Name, Version string
	Online            bool
}

type contact struct {
	Reachable bool
	Error     string
	LastSync  time.Time `json:"last_sync"`
}

const topologyPath = "/api/library/replication/peers"

type topology struct{ Contacts map[string]contact }

func preflight(ctx context.Context, call api) (node, error) {
	out, err := exec.CommandContext(ctx, "ap", "--version").Output()
	if err != nil {
		return node{}, fmt.Errorf("ap --version: %w", err)
	}
	version := strings.TrimSpace(strings.TrimPrefix(string(out), "agentpack "))
	if err := requireVersion("local ap", version); err != nil {
		return node{}, err
	}
	var identity struct{ Node node }
	if err := call(ctx, "GET", "/api/identity", nil, &identity); err != nil {
		return node{}, err
	}
	if identity.Node.Name != "gigacomp" {
		return node{}, errors.New("run this benchmark on gigacomp")
	}
	if err := requireVersion("gigacomp gateway", identity.Node.Version); err != nil {
		return node{}, err
	}
	var status topology
	if err := call(ctx, "GET", topologyPath, nil, &status); err != nil {
		return node{}, err
	}
	var nodes []node
	if err := call(ctx, "GET", "/api/nodes", nil, &nodes); err != nil {
		return node{}, err
	}
	for _, peer := range nodes {
		if peer.Name != "kyiv-grid" {
			continue
		}
		if err := requireVersion(peer.Name, peer.Version); err != nil {
			return node{}, err
		}
		contact := status.Contacts[peer.ID]
		if !peer.Online || !contact.Reachable || contact.Error != "" || contact.LastSync.IsZero() {
			return node{}, errors.New("kyiv-grid is waiting for a successful Topology sync")
		}
		fmt.Fprintf(os.Stderr, "ap %s, gigacomp %s, kyiv-grid %s (Topology synced)\n", version, identity.Node.Version, peer.Version)
		return peer, nil
	}
	return node{}, errors.New("kyiv-grid is missing from Topology")
}

func requireVersion(name, version string) error {
	current, err := semver.StrictNewVersion(strings.TrimPrefix(version, "v"))
	if err != nil || current.LessThan(semver.MustParse(minimum)) {
		return fmt.Errorf("%s must run v%s or newer (reported %q)", name, minimum, version)
	}
	return nil
}

type arm struct {
	name string
	code bool
}

type startRequest struct {
	ID           string `json:"id"`
	Directory    string `json:"directory"`
	Harness      string `json:"harness"`
	Transport    string `json:"transport"`
	FirstMessage string `json:"first_message"`
	network.ChatStartOptions
}

func start(ctx context.Context, call api, a arm, request startRequest, remote bool, delay time.Duration) (err error) {
	var defaults map[string]bool
	if err := call(ctx, "GET", defaultsPath, nil, &defaults); err != nil {
		return err
	}
	for _, key := range []string{"agentpack_tools", "code_mode", "remote_commands"} {
		if _, ok := defaults[key]; !ok {
			return fmt.Errorf("agent defaults lack %s", key)
		}
	}
	if !defaults["agentpack_tools"] || remote && a.code && !defaults["remote_commands"] {
		return errors.New("enable agentpack tools and remote commands for the benchmark")
	}

	// Let in-flight mutations finish on Ctrl-C. The start response confirms the snapshot.
	mutation := context.WithoutCancel(ctx)
	if err := ctx.Err(); err != nil {
		return err
	}
	original := map[string]bool{"code_mode": defaults["code_mode"]}
	defer func() {
		restoreCtx, cancel := context.WithTimeout(mutation, 20*time.Second)
		defer cancel()
		for {
			var restored map[string]bool
			restoreErr := call(restoreCtx, "PUT", defaultsPath, original, &restored)
			if restoreErr == nil && restored["code_mode"] == original["code_mode"] {
				return
			}
			if wait(restoreCtx, delay) != nil {
				err = errors.Join(err, fmt.Errorf("restore agent defaults failed (original code_mode=%t)", original["code_mode"]))
				return
			}
		}
	}()
	if err := call(mutation, "PUT", defaultsPath, map[string]bool{"code_mode": a.code}, nil); err != nil {
		return err
	}
	if err := ctx.Err(); err != nil {
		return err
	}
	var row session.SessionInfo
	if err := call(mutation, "POST", "/api/sessions", request, &row); err != nil {
		return err
	}
	if row.ID != request.ID || !row.Tools || row.CodeMode != a.code || row.ReplaceShell != a.code {
		return errors.New("session did not snapshot the requested arm")
	}
	return nil
}

func wait(ctx context.Context, delay time.Duration) error {
	timer := time.NewTimer(delay)
	defer timer.Stop()
	select {
	case <-ctx.Done():
		return ctx.Err()
	case <-timer.C:
		return nil
	}
}

func main() {
	dry := flag.Bool("dry-run", false, "run one real chat and verify the arm, model, checker, and usage")
	task := flag.String("task", "", "repeat just one task (fan-out, two-machines, coding, or mcp)")
	flag.StringVar(&harnessName, "harness", "claude", "parent chat harness: claude (Opus), or codex, omp, opencode, agent, agy or grok (their default model)")
	flag.StringVar(&modelName, "model", "", "chat model for a non-Claude harness, such as openai/gpt-5.6-sol for opencode")
	flag.BoolVar(&approveRemote, "approve-remote", false, "answer code mode's remote sh prompts in two-machines and count them")
	flag.Parse()
	ctx, stop := signal.NotifyContext(context.Background(), os.Interrupt, syscall.SIGTERM)
	defer stop()
	home, err := paths.UserAgentpackHome()
	if err == nil {
		err = run(ctx, home, *dry, *task, json.NewEncoder(os.Stdout))
	}
	if err != nil {
		fmt.Fprintln(os.Stderr, err)
		if spool, openErr := obs.OpenSpool(home, obs.SpoolOptions{Proc: "codemode-ab"}); openErr == nil {
			_, event := obs.Start(obs.WithSink(context.Background(), spool, obs.BuildMetadata("", "local", "evaluation", state.SchemaVersion())), "evaluation", "codemode_ab")
			event.Fail(errors.New("code mode benchmark failed"))
			event.End()
			_ = spool.Close()
		}
		os.Exit(1)
	}
}

func run(ctx context.Context, home string, dry bool, task string, out *json.Encoder) error {
	tasks := []string{"fan-out", "two-machines", "coding", "mcp"}
	if task != "" {
		switch task {
		case "fan-out", "two-machines", "coding", "mcp":
			tasks = []string{task}
		default:
			return errors.New("unknown benchmark task")
		}
		if dry && task != "coding" {
			return errors.New("the dry run checks only the coding task")
		}
	}
	lock := flock.New(filepath.Join(home, "network", "codemode-ab.lock"), flock.SetPermissions(0600))
	ok, err := lock.TryLock()
	if err != nil {
		return err
	}
	if !ok {
		return errors.New("another code mode benchmark is running")
	}
	defer lock.Unlock()
	call := gatewayAPI(home)
	peer, err := preflight(ctx, call)
	if err != nil {
		return err
	}
	var folders []network.RecentFolder
	if err := call(ctx, "GET", "/api/recent?node="+url.QueryEscape(peer.ID), nil, &folders); err != nil {
		return err
	}
	var remoteDir string
	for _, folder := range folders {
		if folder.NodeID == peer.ID && folder.Harness == "claude" && folder.Available && !folder.DetailsDeferred {
			remoteDir = folder.Directory
			break
		}
	}
	if remoteDir == "" {
		return errors.New("no recent Claude folder on kyiv-grid for the control arm")
	}
	if dry {
		result, err := trial(ctx, call, "coding", arm{"B", true}, 1, peer, remoteDir)
		if err != nil {
			return err
		}
		if err := out.Encode(result); err != nil {
			return err
		}
		// Codex reports tokens but no cost.
		if result.Outcome != "pass" || result.Usage == nil || harnessName == "claude" && result.Usage.CostMicros < 0 {
			return errors.New("live dry run requires a pass with reported usage")
		}
		return nil
	}

	for _, task := range tasks {
		arms := []arm{{"A", false}, {"B", true}}
		for run := 1; run <= 3; run++ {
			// Rotate starting arms to distribute warmup and time-of-day effects.
			for i := range arms {
				a := arms[(i+run-1)%len(arms)]
				fmt.Fprintf(os.Stderr, "%s arm %s run %d\n", task, a.name, run)
				result, err := trial(ctx, call, task, a, run, peer, remoteDir)
				if err != nil {
					return fmt.Errorf("%s arm %s run %d: %w", task, a.name, run, err)
				}
				if err := out.Encode(result); err != nil {
					return err
				}
				if result.Outcome == "agent_error" {
					return errors.New("agent turn failed without usage; see the benchmark session for the provider error")
				}
			}
		}
	}
	return nil
}
