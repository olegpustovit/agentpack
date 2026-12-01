package claude

import (
	"context"
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"strings"

	base "github.com/olegpustovit/agentpack/internal/harness"
	"github.com/olegpustovit/agentpack/internal/paths"
)

const claudeACPPackage = "@agentclientprotocol/claude-agent-acp@0.100.0"

func acpLaunch(ctx base.LaunchContext) (base.ACPLaunch, error) {
	binary, err := base.EnsureACPAdapterExecutable(context.Background(), claudeACPPackage)
	if err != nil {
		return base.ACPLaunch{}, err
	}
	command := base.ACPAdapterCommand(binary)
	claudeBinary, err := claudeCodeExecutable()
	if err != nil {
		return base.ACPLaunch{}, err
	}
	command.Env = append(os.Environ(), "CLAUDE_CODE_EXECUTABLE="+claudeBinary)
	// claude-agent-acp advertises promptQueueing: startTurn pushes a prompt sent during a turn
	// onto Claude Code's input, which takes it in when the current model cycle ends. Its
	// _session/steering injects into the running turn; session/cancel would stop background agents.
	return base.ACPLaunch{Cmd: command, QueuesPrompts: true, Steers: true, PrepareSession: func() (func([]byte) []byte, error) {
		return prepareSessionPlugins(ctx)
	}}, nil
}

func prepareSessionPlugins(ctx base.LaunchContext) (func([]byte) []byte, error) {
	pluginRoot, err := paths.StagingPluginsDirForMode(ctx.ProjectRoot, ctx.Mode.Name())
	if err != nil {
		return nil, err
	}
	plugins, err := stagedPluginDirs(pluginRoot)
	if err != nil {
		return nil, err
	}
	settingsPath := filepath.Join(pluginRoot, "agentpack-bundle", "agentpack-settings.json")
	settingsInfo, err := os.Lstat(settingsPath)
	if err == nil && !settingsInfo.Mode().IsRegular() {
		return nil, fmt.Errorf("staged Claude settings are not a regular file: %s", settingsPath)
	}
	if err != nil && !os.IsNotExist(err) {
		return nil, err
	}
	if os.IsNotExist(err) {
		settingsPath = ""
	}
	disallowed := disallowedSessionTools(ctx)
	var rewrite func([]byte) []byte
	if len(plugins) > 0 || settingsPath != "" || len(disallowed) > 0 {
		rewrite = rewriteSessionPlugins(plugins, settingsPath, disallowed)
	}
	return rewrite, nil
}
func claudeCodeExecutable() (string, error) {
	if strings.TrimSpace(os.Getenv("CLAUDE_CODE_EXECUTABLE")) != "" {
		return base.ResolveBinary("CLAUDE_CODE_EXECUTABLE", "claude")
	}
	return base.Claude.Resolve()
}

func stagedPluginDirs(plugins string) ([]string, error) {
	entries, err := os.ReadDir(plugins)
	if err != nil {
		if os.IsNotExist(err) {
			return nil, nil
		}
		return nil, err
	}
	var dirs []string
	for _, entry := range entries {
		path := filepath.Join(plugins, entry.Name())
		if _, err := os.Stat(filepath.Join(path, ".claude-plugin", "plugin.json")); err == nil {
			dirs = append(dirs, path)
		}
	}
	return dirs, nil
}

// subagentTools is Claude Code's subagent tool and its older name; agentpack tools start helpers instead.
var subagentTools = []string{"Agent", "Task"}

// shellTools are Claude Code's built-in shells, verified on @agentclientprotocol/claude-agent-acp@0.100.0
// (core-fpeb751h.mjs tool list; v2 initialize sets clientCapabilities.terminal=false, so no mcp__acp__* tools).
var shellTools = []string{"Bash", "PowerShell", "KillShell", "KillBash"}

func disallowedSessionTools(ctx base.LaunchContext) []string {
	var names []string
	if ctx.ReplaceSubagents {
		names = append(names, subagentTools...)
	}
	if ctx.ReplaceShell {
		names = append(names, shellTools...)
	}
	return names
}

func rewriteSessionPlugins(pluginDirs []string, settingsPath string, disallowed []string) func([]byte) []byte {
	return func(line []byte) []byte {
		var envelope struct {
			Method string          `json:"method"`
			Params json.RawMessage `json:"params"`
		}
		if err := json.Unmarshal(line, &envelope); err != nil {
			return line
		}
		switch envelope.Method {
		case "session/new", "session/load", "session/resume":
		default:
			return line
		}
		params := map[string]any{}
		if len(envelope.Params) > 0 {
			if err := json.Unmarshal(envelope.Params, &params); err != nil {
				return line
			}
		}
		meta, _ := params["_meta"].(map[string]any)
		if meta == nil {
			meta = map[string]any{}
		}
		claudeCode, _ := meta["claudeCode"].(map[string]any)
		if claudeCode == nil {
			claudeCode = map[string]any{}
		}
		options, _ := claudeCode["options"].(map[string]any)
		if options == nil {
			options = map[string]any{}
		}
		// The SDK takes plugins as {type: "local", path}; a bare path is rejected.
		seen := map[string]bool{}
		var merged []any
		if existing, ok := options["plugins"].([]any); ok {
			for _, item := range existing {
				if plugin, ok := item.(map[string]any); ok {
					if path, _ := plugin["path"].(string); path != "" && !seen[path] {
						seen[path] = true
						merged = append(merged, plugin)
					}
				}
			}
		}
		for _, path := range pluginDirs {
			if !seen[path] {
				seen[path] = true
				merged = append(merged, map[string]any{"type": "local", "path": path})
			}
		}
		if len(merged) > 0 {
			options["plugins"] = merged
		}
		if settingsPath != "" {
			options["settings"] = settingsPath
		}
		if len(disallowed) > 0 {
			existing, _ := options["disallowedTools"].([]any)
			for _, name := range disallowed {
				existing = append(existing, name)
			}
			options["disallowedTools"] = existing
		}
		claudeCode["options"] = options
		meta["claudeCode"] = claudeCode
		params["_meta"] = meta
		encoded, err := json.Marshal(params)
		if err != nil {
			return line
		}
		var out map[string]any
		if err := json.Unmarshal(line, &out); err != nil {
			return line
		}
		out["params"] = json.RawMessage(encoded)
		rewritten, err := json.Marshal(out)
		if err != nil {
			return line
		}
		return rewritten
	}
}
