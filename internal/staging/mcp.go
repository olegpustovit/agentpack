package staging

import (
	"encoding/json"
	"log"
	"os"
	"path/filepath"
	"sort"
	"strings"

	"github.com/olegpustovit/agentpack/internal/cache"
	base "github.com/olegpustovit/agentpack/internal/harness"
	"github.com/olegpustovit/agentpack/internal/hooks"
	"github.com/olegpustovit/agentpack/internal/lockfile"
	"github.com/olegpustovit/agentpack/internal/manifest"
	"github.com/olegpustovit/agentpack/internal/mcp"
	"github.com/olegpustovit/agentpack/internal/mode"
	"github.com/olegpustovit/agentpack/internal/paths"
)

type MCPCollectionPlan struct {
	Entries  mcp.Entries
	Warnings []MCPCollectionWarning
}

type MCPCollectionWarning struct{ Source, Message string }

func warnMCP(warnings *[]MCPCollectionWarning, source, message string) {
	*warnings = append(*warnings, MCPCollectionWarning{Source: source, Message: message})
}

// CollectMCP applies the canonical precedence: plugins, manifest, then .agents.
func CollectMCP(projectRoot string, lock lockfile.PackLock, projectManifest *manifest.Manifest, effective *mode.Effective) (mcp.Entries, error) {
	plan, err := CollectMCPPlan(projectRoot, lock, projectManifest, effective)
	if err != nil {
		return nil, err
	}
	for _, warning := range plan.Warnings {
		log.Printf("warning: %s: %s", warning.Source, warning.Message)
	}
	return plan.Entries, nil
}

func CollectMCPPlan(projectRoot string, lock lockfile.PackLock, projectManifest *manifest.Manifest, effective *mode.Effective) (MCPCollectionPlan, error) {
	merged := make(mcp.Entries)
	var warnings []MCPCollectionWarning
	plugins := lock.Plugins()
	sort.Slice(plugins, func(i, j int) bool { return plugins[i].CacheKey < plugins[j].CacheKey })
	for _, plugin := range plugins {
		if plugin.CacheKey == "" || disabledPlugin(lock, plugin.CacheKey) {
			continue
		}
		if effective != nil {
			allowed, err := effective.AllowsPackagePath(plugin.Module, "mcp.json")
			if err != nil {
				return MCPCollectionPlan{}, err
			}
			if !allowed {
				continue
			}
		}
		root, err := cache.EntryDir(plugin.CacheKey)
		if err != nil {
			continue
		}
		mergePluginMCP(root, plugin, effective, merged, &warnings)
	}
	if projectManifest != nil {
		for name, server := range projectManifest.MCP.Servers {
			if effective == nil || effective.AllowsMCP(name) {
				merged[name] = mcp.Entry{Server: server, Source: mcp.Manifest}
			}
		}
	}
	dotPath := filepath.Join(paths.ProjectDotAgentsDir(projectRoot), "mcp.json")
	allowDotAgents := true
	if effective != nil {
		allowed, err := effective.AllowsDotAgentsPath("mcp.json")
		if err != nil {
			return MCPCollectionPlan{}, err
		}
		allowDotAgents = allowed
	}
	if allowDotAgents {
		mergeMCPFile(dotPath, mcp.Entry{Source: mcp.DotAgents}, ".agents/mcp.json", effective, merged, &warnings)
	}
	if projectManifest != nil {
		for name, enabled := range projectManifest.MCP.Enabled {
			if entry, ok := merged[name]; ok {
				disabled := !enabled
				entry.Server.Disabled = &disabled
				merged[name] = entry
			}
		}
	}
	return MCPCollectionPlan{Entries: merged, Warnings: warnings}, nil
}

func disabledPlugin(lock lockfile.PackLock, key string) bool {
	short := key
	if len(short) > 16 {
		short = short[:16]
	}
	for _, disabled := range lock.Config.DisabledPlugins {
		if disabled == key || disabled == short {
			return true
		}
	}
	return false
}

// mergeMCPFile reads one MCP definition file, in the wrapped or the bare form.
// A file or a server that cannot be read is skipped with a warning naming it.
func mergeMCPFile(path string, origin mcp.Entry, label string, effective *mode.Effective, merged mcp.Entries, warnings *[]MCPCollectionWarning) {
	data, err := os.ReadFile(path)
	if os.IsNotExist(err) {
		return
	}
	if err != nil {
		warnMCP(warnings, label, "unreadable MCP definition")
		return
	}
	servers, parseWarnings, err := mcp.ParseServers(data)
	if err != nil {
		warnMCP(warnings, label, "invalid MCP definition")
		return
	}
	for _, warning := range parseWarnings {
		warnMCP(warnings, label, "invalid server entry: "+warning)
	}
	mergeServers(servers, origin, effective, merged)
}

func mergeServers(servers map[string]mcp.Server, origin mcp.Entry, effective *mode.Effective, merged mcp.Entries) {
	for name, server := range servers {
		if effective == nil || effective.AllowsMCP(name) {
			origin.Server = server
			merged[name] = origin
		}
	}
}

// mergePluginMCP reads every place a plugin may define MCP servers, as the
// vendors' plugin formats give them: the root mcp.json (Cursor) and .mcp.json
// (Claude Code, Codex), then what each plugin.json declares under mcpServers,
// as a path or inline. Codex is read first, then Cursor, then Claude Code; a
// later definition of the same server name wins.
func mergePluginMCP(root string, plugin lockfile.Package, effective *mode.Effective, merged mcp.Entries, warnings *[]MCPCollectionWarning) {
	origin := mcp.Entry{Source: mcp.Plugin, Module: plugin.Module, CacheKey: plugin.CacheKey}
	read := make(map[string]bool)
	file := func(path, relative string) {
		resolved, err := filepath.EvalSymlinks(path)
		if err != nil || read[resolved] {
			return
		}
		read[resolved] = true
		mergeMCPFile(resolved, origin, plugin.Module+" "+relative, effective, merged, warnings)
	}
	// The cache keeps a copy of .mcp.json as mcp.json; reading the original
	// last lets the Claude Code and Codex file win where a package has both.
	file(filepath.Join(root, "mcp.json"), "mcp.json")
	file(filepath.Join(root, ".mcp.json"), ".mcp.json")
	for _, pluginManifest := range cache.ReadPluginManifests(root) {
		label := plugin.Module + " " + pluginManifest.Relative + " mcpServers"
		declared, inline := pluginManifest.Declared("mcpServers")
		for _, path := range declared {
			if strings.Contains(path, "://") || !strings.EqualFold(filepath.Ext(path), ".json") {
				warnMCP(warnings, label, "unsupported MCP definition source; only in-package .json files are read")
				continue
			}
			resolved, err := cache.ResolveInside(root, path)
			if err != nil {
				warnMCP(warnings, label, "MCP definition path escapes package or cannot be resolved")
				continue
			}
			file(resolved, strings.TrimPrefix(path, "./"))
		}
		for _, value := range inline {
			var raw map[string]json.RawMessage
			if err := json.Unmarshal(value, &raw); err != nil {
				warnMCP(warnings, label, "inline MCP definition is not an object")
				continue
			}
			servers, parseWarnings := mcp.DecodeServers(raw)
			for _, warning := range parseWarnings {
				warnMCP(warnings, label, "invalid server entry: "+warning)
			}
			mergeServers(servers, origin, effective, merged)
		}
	}
}

// applyMCPCredentials routes servers with a stored credential through the bridge.
func applyMCPCredentials(projectRoot string, entries mcp.Entries) (mcp.Entries, error) {
	path, err := paths.MCPCredentialIndexPath()
	if err != nil {
		return nil, err
	}
	index, err := mcp.ReadCredentialIndex(path)
	if err != nil {
		return nil, err
	}
	logins, err := mcp.ReadProjectLogins(projectRoot)
	if err != nil {
		return nil, err
	}
	applied, notes := mcp.ApplyCredentials(entries, index, logins, hooks.Executable())
	for _, note := range notes {
		log.Printf("warning: %s", note)
	}
	return applied, nil
}

// projectedCodeServers are the servers projection gave a harness, as code mode runs them: Vault
// HTTP servers through their bridge, other HTTP servers directly, and local servers by command.
// A remote server that signs in with OAuth stays with the agent, which holds that login.
func projectedCodeServers(entries mcp.Entries, projection base.MCPProjection) map[string]mcp.CodeServer {
	var servers map[string]mcp.CodeServer
	for _, projected := range projection.Servers {
		entry := entries[projected.Name]
		server := entry.Server
		if projected.Winner == "user" || server.Disabled != nil && *server.Disabled {
			continue
		}
		var code mcp.CodeServer
		switch {
		case entry.Bridge != nil:
			code = *entry.Bridge
		case server.IsRemote() && server.OAuth == nil:
			code = mcp.CodeServer{URL: *server.URL, Headers: server.Headers, SSE: server.Type != nil && strings.EqualFold(*server.Type, "sse")}
		case server.Command != nil:
			code = mcp.CodeServer{Command: *server.Command, Args: server.Args, Env: server.Env}
			if server.Cwd != nil {
				code.Cwd = *server.Cwd
			}
		default:
			continue
		}
		if servers == nil {
			servers = make(map[string]mcp.CodeServer)
		}
		servers[projected.Name] = code
	}
	return servers
}

func writeCodeServers(bundle string, bridges map[base.Target]map[string]mcp.CodeServer) error {
	path := filepath.Join(bundle, mcp.CodeServersFile)
	if len(bridges) == 0 {
		if err := os.Remove(path); err != nil && !os.IsNotExist(err) {
			return err
		}
		return nil
	}
	data, err := json.Marshal(bridges)
	if err != nil {
		return err
	}
	if err := os.MkdirAll(bundle, 0o700); err != nil {
		return err
	}
	return paths.WriteAtomic(path, data, 0o600)
}
