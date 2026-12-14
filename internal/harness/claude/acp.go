package claude

import (
	"context"
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"regexp"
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
	env := os.Environ()
	if fallback := macSyncedCredentialEnv(); fallback != nil {
		if _, selected, _ := authStatusWithFallback(context.Background(), claudeBinary, fallback); selected != nil {
			env = selected
		}
	}
	command.Env = acpCommandEnv(env, claudeBinary, ctx.ReplaceSubagents)
	// claude-agent-acp advertises promptQueueing: startTurn pushes a prompt sent during a turn
	// onto Claude Code's input, which takes it in when the current model cycle ends. Its
	// _session/steering injects into the running turn; session/cancel would stop background agents.
	return base.ACPLaunch{Cmd: command, QueuesPrompts: true, Steers: true, PrepareSession: func() (func([]byte) []byte, error) {
		return prepareSessionPlugins(ctx)
	}}, nil
}

func acpCommandEnv(env []string, claudeBinary string, replaceSubagents bool) []string {
	env = append(env, "CLAUDE_CODE_EXECUTABLE="+claudeBinary)
	if replaceSubagents {
		// Workflows can fan out to native subagents independently of the Agent tool.
		env = append(env, "CLAUDE_CODE_DISABLE_WORKFLOWS=1")
	}
	return env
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
	if ctx.CodeMode {
		servers, err := base.StagedCodeServers(ctx, base.Claude)
		if err != nil {
			return nil, err
		}
		for name := range servers {
			// A server-level rule covers all of the bundle plugin's server's tools; scripts reach them.
			disallowed = append(disallowed, "mcp__plugin_agentpack-bundle_"+claudeMCPName.ReplaceAllString(name, "_"))
		}
	}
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

// codeModeReplaced are the Claude Code tools that code mode scripts replace: the shell tools (Monitor
// streams a command's output) and the file tools, as Claude Code's own Code Mode hides them. Verified on
// claude-agent-acp@0.100.0; it offers no mcp__acp__ terminal tools because the client sets terminal=false.
var codeModeReplaced = []string{"Bash", "PowerShell", "Monitor", "Read", "Write", "Edit", "MultiEdit", "NotebookEdit", "Glob", "Grep"}

// claudeMCPName matches what Claude Code replaces in an MCP server name to form its tool names.
var claudeMCPName = regexp.MustCompile(`[^a-zA-Z0-9_-]`)

func disallowedSessionTools(ctx base.LaunchContext) []string {
	var names []string
	if ctx.ReplaceSubagents {
		names = append(names, subagentTools...)
	}
	if ctx.CodeMode {
		names = append(names, codeModeReplaced...)
	}
	return names
}

func rewriteSessionPlugins(pluginDirs []string, settingsPath string, disallowed []string) func([]byte) []byte {
	return rewriteSessionOptions(func(options map[string]any) {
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
	})
}

func rewriteSessionOptions(configure func(map[string]any)) func([]byte) []byte {
	return func(line []byte) []byte {
		var envelope struct {
			Method string          `json:"method"`
			Params json.RawMessage `json:"params"`
		}
		if err := json.Unmarshal(line, &envelope); err != nil {
			return line
		}
		if result := nativePlan(3, envelope.Method); len(result) == 1 {
			if result[0] != "configure" {
				return line
			}
		} else {
			switch envelope.Method {
			case "session/new", "session/load", "session/resume", "session/fork":
			default:
				return line
			}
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
		configure(options)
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
