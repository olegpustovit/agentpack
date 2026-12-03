package network

import (
	"cmp"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"path/filepath"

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
				if err := staged.pre(ctx, dir, req); err != nil {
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
	return commandHooks{}.run(ctx, dir, nil, req)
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

func (h commandHooks) pre(ctx context.Context, dir string, req ExecRequest) error {
	tool, input := hookTool(dir, req)
	outcome, err := h.dispatch(ctx, hooks.PreToolUse, dir, tool, input, nil)
	if err == nil && outcome.Result.Decision == hooks.Deny {
		err = errors.New(cmp.Or(outcome.Result.Message, "blocked by a hook"))
	}
	return err
}

// run runs a command or file operation and its PostToolUse hooks.
func (h commandHooks) run(ctx context.Context, dir string, env []string, req ExecRequest) (ExecResult, error) {
	result, _, err := h.runWithChanges(ctx, dir, env, req)
	return result, err
}

func (h commandHooks) runWithChanges(ctx context.Context, dir string, env []string, req ExecRequest) (ExecResult, []FileChange, error) {
	if req.File == nil {
		result, err := RunCommand(ctx, dir, env, req)
		if err == nil {
			_, _ = h.dispatch(ctx, hooks.PostToolUse, dir, "Bash", map[string]string{"command": req.Cmd}, result)
		}
		return result, nil, err
	}
	text, changes, err := RunFileOp(dir, *req.File)
	if err != nil {
		return ExecResult{}, changes, err
	}
	if req.File.Op == "patch" {
		// Hooks match the file tools they know, so each file a patch writes reports as a Write.
		for _, change := range changes {
			if change.New != "" {
				_, _ = h.dispatch(ctx, hooks.PostToolUse, dir, "Write", map[string]string{"file_path": change.Path, "content": change.New}, map[string]string{"filePath": change.Path})
			}
		}
	} else {
		tool, input := hookTool(dir, req)
		_, _ = h.dispatch(ctx, hooks.PostToolUse, dir, tool, input, map[string]string{"filePath": input["file_path"].(string), "output": text})
	}
	return ExecResult{Stdout: text}, changes, nil
}

// hookTool names a request as hooks know it: Bash for a command, Claude Code's file tools for
// read, write and edit, and apply_patch for a patch.
func hookTool(dir string, req ExecRequest) (string, map[string]any) {
	op := req.File
	if op == nil {
		return "Bash", map[string]any{"command": req.Cmd}
	}
	path := op.Path
	if path != "" && !filepath.IsAbs(path) {
		path = filepath.Join(dir, path)
	}
	switch op.Op {
	case "read":
		return "Read", map[string]any{"file_path": path, "offset": op.Offset, "limit": op.Limit}
	case "write":
		return "Write", map[string]any{"file_path": path, "content": op.Content}
	case "edit":
		return "Edit", map[string]any{"file_path": path, "old_string": op.Old, "new_string": op.New, "replace_all": op.ReplaceAll}
	}
	return "apply_patch", map[string]any{"patch": op.Patch}
}

func (h commandHooks) dispatch(ctx context.Context, event hooks.Event, dir, tool string, toolInput, response any) (hooks.DispatchOutcome, error) {
	if h.renderer == nil {
		return hooks.DispatchOutcome{}, nil
	}
	input := map[string]any{"hook_event_name": event, "session_id": h.session, "cwd": dir, "tool_name": tool, "tool_input": toolInput}
	if response != nil {
		input["tool_response"] = response
	}
	stdin, err := json.Marshal(input)
	if err != nil {
		return hooks.DispatchOutcome{}, err
	}
	return hooks.Dispatch(ctx, hooks.DispatchArgs{Renderer: h.renderer, Event: event, SpecsDirectory: h.specs, Directory: dir, Stdin: stdin})
}
