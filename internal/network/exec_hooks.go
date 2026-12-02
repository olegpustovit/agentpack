package network

import (
	"cmp"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"os"

	base "github.com/olegpustovit/agentpack/internal/harness"
	"github.com/olegpustovit/agentpack/internal/harness/registry"
	"github.com/olegpustovit/agentpack/internal/hooks"
	"github.com/olegpustovit/agentpack/internal/mode"
	"github.com/olegpustovit/agentpack/internal/paths"
	packSync "github.com/olegpustovit/agentpack/internal/sync"
)

// RunRemoteCommand runs with the receiving gateway's environment and its own staged hooks.
// The gateway has already enforced peer authentication and the source chat's approval.
func RunRemoteCommand(ctx context.Context, dir string, target base.Target, modeName string, req ExecRequest) (ExecResult, error) {
	project := sessionDefinitionRoot("", dir)
	modeName = cmp.Or(modeName, mode.DefaultName)
	stage := base.StageContext{ProjectRoot: project, WorkspaceRoot: dir, LaunchTarget: &target}

	// If another harness published the current root, check the last full sync and
	// target launch as well. A present harness with no specs has no hooks.
	candidates := []string{""}
	for len(candidates) != 0 {
		recorded := candidates[0]
		candidates = candidates[1:]
		root, release, err := paths.LeaseStagingRoot(project, modeName, recorded)
		if err != nil {
			return ExecResult{}, fmt.Errorf("lease staged hooks: %w", err)
		}
		if root != "" {
			stage.GenerationRoot = root
			staged, err := stagedCommandHooks(stage, target, "")
			if err == nil {
				defer release()
				if err := staged.pre(ctx, dir, req.Cmd); err != nil {
					return ExecResult{}, err
				}
				return staged.run(ctx, dir, nil, req)
			}
			_ = release()
			if !os.IsNotExist(err) {
				return ExecResult{}, err
			}
		}
		if recorded == "" {
			candidates, err = packSync.RecordedStagingRoots(project, modeName, target)
			if err != nil {
				return ExecResult{}, fmt.Errorf("read staged hook generations: %w", err)
			}
		}
	}
	return RunCommand(ctx, dir, nil, req)
}

type commandHooks struct {
	renderer hooks.Renderer
	specs    string
	session  string
}

func stagedCommandHooks(stage base.StageContext, target base.Target, session string) (commandHooks, error) {
	entry, err := registry.ByTarget(target)
	if err != nil || entry.Hooks == nil {
		return commandHooks{}, err
	}
	root, err := entry.Root(stage)
	if err != nil {
		return commandHooks{}, err
	}
	// A launch stages only its own harness. A missing harness root may need a
	// different generation, while a present harness with no specs has no hooks.
	if stage.GenerationRoot != "" {
		info, err := os.Stat(root)
		if err != nil {
			return commandHooks{}, err
		}
		if !info.IsDir() {
			return commandHooks{}, errors.New("staged harness root is not a directory")
		}
	}
	return commandHooks{renderer: entry.Hooks, specs: hooks.HookAssetRoot(target, root), session: session}, nil
}

func (h commandHooks) pre(ctx context.Context, dir, command string) error {
	outcome, err := h.dispatch(ctx, hooks.PreToolUse, dir, command, nil)
	if err == nil && outcome.Result.Decision == hooks.Deny {
		err = errors.New(cmp.Or(outcome.Result.Message, "blocked by a hook"))
	}
	return err
}

func (h commandHooks) run(ctx context.Context, dir string, env []string, req ExecRequest) (ExecResult, error) {
	result, err := RunCommand(ctx, dir, env, req)
	if err == nil {
		_, _ = h.dispatch(ctx, hooks.PostToolUse, dir, req.Cmd, &result)
	}
	return result, err
}

func (h commandHooks) dispatch(ctx context.Context, event hooks.Event, dir, command string, result *ExecResult) (hooks.DispatchOutcome, error) {
	if h.renderer == nil {
		return hooks.DispatchOutcome{}, nil
	}
	input := map[string]any{"hook_event_name": event, "session_id": h.session, "cwd": dir, "tool_name": "Bash", "tool_input": map[string]string{"command": command}}
	if result != nil {
		input["tool_response"] = result
	}
	stdin, err := json.Marshal(input)
	if err != nil {
		return hooks.DispatchOutcome{}, err
	}
	return hooks.Dispatch(ctx, hooks.DispatchArgs{Renderer: h.renderer, Event: event, SpecsDirectory: h.specs, Directory: dir, Stdin: stdin})
}
