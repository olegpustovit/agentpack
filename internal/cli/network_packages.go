package cli

import (
	"context"
	"errors"
	"fmt"
	"maps"
	"os"
	"path/filepath"
	"slices"
	"strings"

	"github.com/olegpustovit/agentpack/internal/gateway"
	"github.com/olegpustovit/agentpack/internal/gateway/projectartifacts"
	"github.com/olegpustovit/agentpack/internal/lockfile"
	"github.com/olegpustovit/agentpack/internal/manifest"
	"github.com/olegpustovit/agentpack/internal/mcp"
	"github.com/olegpustovit/agentpack/internal/mode"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/paths"
	"github.com/olegpustovit/agentpack/internal/registry"
	"github.com/olegpustovit/agentpack/internal/staging"
	packSync "github.com/olegpustovit/agentpack/internal/sync"
)

// restartStaleSessions reloads the running sessions a change to definitionRoot affected.
func (runner Runner) restartStaleSessions(ctx context.Context, definitionRoot string) error {
	home, err := paths.UserAgentpackHome()
	if err != nil {
		return err
	}
	sessions, err := network.Sessions(ctx, home)
	if err != nil {
		return err
	}
	reloads, err := network.RestartStaleSessions(ctx, home, &runner.Service, definitionRoot, sessions)
	for _, reload := range reloads {
		when := "restarting"
		if reload.Deferred {
			when = "will reload when idle:"
		}
		fmt.Fprintf(runner.Stderr, "agentpack: %s %s in %s (mode %s) after its environment changed\n", when, reload.Harness, reload.Workspace, reload.Mode)
	}
	return err
}

func (runner Runner) installNetworkPackage(ctx context.Context, directory, spec string, restart bool, previewDigest string) error {
	return runner.installNetworkProject(ctx, directory, restart, func(ctx context.Context, root string) error {
		if err := registry.CheckInstallPreview(root, spec, previewDigest); err != nil {
			if !errors.Is(err, registry.ErrPreviewChanged) || paths.FoldedPathBase(root, directory) == root || paths.IsRegularFile(paths.ManifestPath(root)) || paths.IsRegularFile(paths.LockPath(root)) {
				return err
			}
			if err := registry.CheckInstallPreview(directory, spec, previewDigest); err != nil {
				return err
			}
		}
		service := runner.Service
		service.WorkspaceRoot = directory
		_, err := service.AddAll(ctx, root, spec)
		return err
	})
}

// installNetworkMCP is `agentpack mcp add` for a recent folder, from POST /api/mcp/servers.
func (runner Runner) installNetworkMCP(ctx context.Context, directory string, input registry.MCPServerInput, restart bool) error {
	server, err := mcpServerFrom(input)
	if err != nil {
		return err
	}
	return runner.installNetworkProject(ctx, directory, restart, func(ctx context.Context, root string) error {
		if err := ensureFoldedMCPLock(root, directory); err != nil {
			return err
		}
		return runner.addMCPServer(ctx, root, input.Name, server, false, true)
	})
}

// A committed install can take longer to reload across workers than the client can wait.
func (runner Runner) installNetworkProject(ctx context.Context, directory string, restart bool, change func(context.Context, string) error) error {
	var reload func(context.Context, string) error
	if restart {
		reload = func(ctx context.Context, definition string) error {
			obs.Go("gateway.package_reload", func() {
				ctx, event := obs.Start(context.WithoutCancel(ctx), "gateway.package_reload", "restart affected sessions")
				defer event.End()
				event.Fail(runner.restartStaleSessions(ctx, definition))
			})
			return nil
		}
	}
	return runner.changeNetworkProject(ctx, directory, true, reload, change)
}

// changeNetworkProject edits the definition and captures it before reloading its running agents.
func (runner Runner) changeNetworkProject(ctx context.Context, directory string, install bool, reload func(context.Context, string) error, change func(context.Context, string) error) error {
	packContext, err := resolveInvocationContext(Invocation{Global: Global{WorkspaceRoot: directory}}, true)
	if err != nil {
		return err
	}
	home, err := paths.UserAgentpackHome()
	if err != nil {
		return err
	}
	definition, err := projectartifacts.EditLocalProjectPack(ctx, home, directory, packContext.DefinitionRoot, install, change)
	if err != nil {
		return err
	}
	var captureErr error
	if paths.FoldedPathBase(definition, directory) == definition {
		captureErr = captureNetworkEnvironment(definition, directory, "")
		if captureErr != nil {
			captureErr = fmt.Errorf("project settings saved, but Library capture failed: %w", captureErr)
		}
	}
	if reload == nil {
		return captureErr
	}
	reloadErr := reload(ctx, definition)
	if reloadErr != nil {
		reloadErr = errors.Join(projectartifacts.ErrProjectReload, reloadErr)
	}
	return errors.Join(captureErr, reloadErr)
}

// projectContents converts pack.lock into the node's project view. Commands, arguments,
// environment and headers never leave the node.
func projectContents(locked lockfile.PackLock, project *manifest.Manifest) network.ProjectContents {
	contents := network.ProjectContents{Packages: []network.ProjectPackage{}, MCP: []network.ProjectMCP{}, Modes: []network.ProjectMode{}}
	for _, pkg := range locked.Packages {
		contents.Packages = append(contents.Packages, network.ProjectPackage{
			Module: pkg.Module, Commit: pkg.Commit, ContentHash: pkg.ContentHash, CacheKey: pkg.CacheKey,
			Kind: string(pkg.Kind), Name: pkg.Name, URL: pkg.URL, Direct: pkg.Direct,
		})
	}
	for _, server := range locked.MCPServers {
		contents.MCP = append(contents.MCP, network.ProjectMCP{
			Name: server.Name, Source: server.Source, Launcher: server.Launcher, Status: server.Status,
			Package: server.Package, Version: server.Version, Integrity: server.Integrity, Host: server.Host, Reason: server.Reason,
		})
	}
	names := []string{mode.DefaultName}
	if project != nil {
		names = project.ListModeNames()
	}
	for _, name := range names {
		definition := mode.ImplicitDefault()
		if project != nil {
			definition, _ = project.ModeDefinition(name)
		}
		contents.Modes = append(contents.Modes, projectMode(name, definition, contents))
	}
	return contents
}

// projectMode reports what a mode turns off, so the new-session sheet can show it before launch.
// A package is off when its package-level selectors and base exclude it; any path selector marks it partial.
func projectMode(name string, definition mode.Definition, contents network.ProjectContents) network.ProjectMode {
	definition.ApplyDefaults()
	parse := func(raws []string) []mode.Selector {
		selectors := []mode.Selector{}
		for _, raw := range raws {
			if selector, err := mode.ParseSelector(raw); err == nil {
				selectors = append(selectors, selector)
			}
		}
		return selectors
	}
	enabled, disabled := parse(definition.Enable), parse(definition.Disable)
	view := network.ProjectMode{Name: name, OffPackages: []string{}, PartialPackages: []string{}, OffMCP: []string{}}
	effective, err := mode.NewEffective(name, definition, nil)
	if err != nil {
		return view // launching this mode fails anyway; the launch reports why
	}
	for _, pkg := range contents.Packages {
		whole := func(selectors []mode.Selector) bool {
			return slices.ContainsFunc(selectors, func(s mode.Selector) bool { return s.Kind == mode.SelectorPackage && s.Module == pkg.Module })
		}
		paths := slices.ContainsFunc(append(append([]mode.Selector{}, enabled...), disabled...), func(s mode.Selector) bool {
			return s.Kind == mode.SelectorPackagePath && s.Module == pkg.Module
		})
		off := whole(disabled) || (!whole(enabled) && definition.Base != mode.BaseAll)
		switch {
		case off && !paths:
			view.OffPackages = append(view.OffPackages, pkg.Module)
		case paths:
			view.PartialPackages = append(view.PartialPackages, pkg.Module)
		}
	}
	for _, server := range contents.MCP {
		if !effective.AllowsMCP(server.Name) {
			view.OffMCP = append(view.OffMCP, server.Name)
		}
	}
	return view
}

// readProjectMCP returns the command fields the owner can edit.
func readProjectMCP(directory, name string) (registry.MCPServerInput, error) {
	packContext, err := resolveInvocationContext(Invocation{Global: Global{WorkspaceRoot: directory}}, true)
	if err != nil {
		return registry.MCPServerInput{}, err
	}
	project, err := manifest.Load(packContext.DefinitionRoot)
	if err != nil {
		return registry.MCPServerInput{}, err
	}
	if project != nil {
		if server, ok := project.MCP.Servers[name]; ok && server.Command != nil && server.URL == nil {
			return registry.MCPServerInput{Name: name, Command: *server.Command, Args: server.Args, Cwd: server.Cwd}, nil
		}
	}
	return registry.MCPServerInput{}, os.ErrNotExist
}

func (runner Runner) saveNetworkProject(ctx context.Context, input gateway.ProjectSettingsInput) error {
	return runner.changeNetworkProject(ctx, input.Directory, len(input.Add)+len(input.Servers) > 0, runner.restartStaleSessions, func(ctx context.Context, root string) (err error) {
		runner.Service.WorkspaceRoot = input.Directory
		loginPath, err := paths.ProjectMCPLoginsPath(root)
		if err != nil {
			return err
		}
		pluginLoginPath, err := paths.ProjectMCPPluginLoginsPath(root)
		if err != nil {
			return err
		}
		rollback, err := packSync.KeepProjectFiles(root, loginPath, pluginLoginPath)
		if err != nil {
			return err
		}
		defer func() {
			if err != nil {
				err = errors.Join(err, rollback())
			}
		}()

		project, err := manifest.Load(root)
		if err != nil {
			return err
		}
		if module := input.RemoveModule; module != "" {
			if project == nil {
				return gateway.ErrPackageNotDirect
			}
			if _, exists := project.Dependencies[module]; !exists {
				return gateway.ErrPackageNotDirect
			}
			if _, err := runner.Service.Remove(ctx, root, module); err != nil {
				return err
			}
		}
		for _, spec := range input.Add {
			if _, err := runner.Service.AddAll(ctx, root, spec); err != nil {
				return err
			}
		}
		if len(input.RenameMCP) > 0 {
			if err := runner.renameProjectMCP(root, input.Directory, input.RenameMCP); err != nil {
				return err
			}
			project, err = manifest.Load(root)
			if err != nil {
				return err
			}
		}
		for _, name := range input.RemoveMCP {
			if _, err := manifest.RemoveMCPServer(root, name); err != nil {
				return err
			}
		}
		for _, entry := range input.Servers {
			server, err := mcpServerFrom(entry)
			if err != nil {
				return err
			}
			if server.IsRemote() {
				if _, err := mcp.CanonicalURL(entry.URL); err != nil {
					return errors.New("MCP server URL must be http(s) without credentials")
				}
			}
			if project != nil {
				if current, ok := project.MCP.Servers[entry.Name]; ok {
					if server.IsRemote() && entry.URL == mcp.LoginURL(current) {
						entry.URL, server.URL = *current.URL, current.URL
					}
					if current.IsRemote() != server.IsRemote() ||
						current.IsRemote() && *current.URL != entry.URL ||
						current.Command != nil && *current.Command != entry.Command {
						if len(current.Headers) > 0 || len(current.Env) > 0 || current.OAuth != nil || current.Credential != "" {
							return fmt.Errorf("changing the endpoint of a server with private configuration requires editing agentpack.toml")
						}
					}
					if !slices.Contains(input.RemoveMCP, entry.Name) && current.IsRemote() && server.IsRemote() &&
						(current.Type == nil && *server.Type == "http" || current.Type != nil && *current.Type == *server.Type) {
						if err := manifest.UpdateMCPServerURL(root, entry.Name, entry.URL); err != nil {
							return err
						}
						continue
					}
					server.Headers, server.OAuth, server.Credential = current.Headers, current.OAuth, current.Credential
					server.Env, server.Disabled = current.Env, current.Disabled
					if entry.Cwd == nil {
						server.Cwd = current.Cwd
					}
				}
			}
			if err := manifest.AddMCPServer(root, entry.Name, server); err != nil {
				return err
			}
		}
		if len(input.Servers)+len(input.RemoveMCP)+len(input.RenameMCP) > 0 {
			if err := ensureFoldedMCPLock(root, input.Directory); err != nil {
				return err
			}
			if err := runner.Service.RefreshMCPRecords(ctx, root, len(input.Servers) > 0, false, input.RenameMCP); err != nil {
				return err
			}
		}
		for url, id := range input.Logins {
			if err := mcp.SaveProjectLogin(loginPath, url, id); err != nil {
				return err
			}
		}
		if len(input.PluginLogins)+len(input.MCPEnabled) > 0 {
			locked, err := runner.Service.LoadLock(root)
			if err != nil && !errors.Is(err, os.ErrNotExist) {
				return err
			}
			project, err := manifest.Load(root)
			if err != nil {
				return err
			}
			plan, err := staging.CollectMCPPlan(input.Directory, locked, project, nil)
			if err != nil {
				return err
			}
			for name, login := range input.PluginLogins {
				if !login.Matches(plan.Entries[name]) {
					return gateway.ErrProjectPluginServerChanged
				}
			}
			for name := range input.MCPEnabled {
				if _, ok := plan.Entries[name]; !ok {
					return gateway.ErrProjectPluginServerChanged
				}
			}
			if len(input.MCPEnabled) > 0 {
				if project == nil {
					if err := manifest.WriteStub(root, filepath.Base(root), "0.0.1"); err != nil {
						return err
					}
				}
				if err := manifest.SetMCPEnabled(root, input.MCPEnabled); err != nil {
					return err
				}
			}
			if len(input.PluginLogins) > 0 {
				return mcp.SaveProjectPluginLogins(pluginLoginPath, input.PluginLogins)
			}
		}
		return nil
	})
}

// Called under the definition lock, after changing packages that may supply MCP servers.
func (runner Runner) renameProjectMCP(root, workspace string, names map[string]string) error {
	locked, err := runner.Service.LoadLock(root)
	if err != nil && !errors.Is(err, os.ErrNotExist) {
		return err
	}
	project, err := manifest.Load(root)
	if err != nil {
		return err
	}
	plan, err := staging.CollectMCPPlan(workspace, locked, project, nil)
	if err != nil {
		return err
	}
	destinations := make(map[string]bool, len(names))
	for _, old := range slices.Sorted(maps.Keys(names)) {
		name := names[old]
		if !manifest.ValidMCPName(name) {
			return gateway.ProjectMCPRenameError("MCP server names must contain only letters, numbers, hyphens, or underscores")
		}
		entry, exists := plan.Entries[old]
		if !exists {
			return gateway.ProjectMCPRenameError(fmt.Sprintf("MCP server %q does not exist in this project", old))
		}
		if entry.Source != mcp.Manifest {
			return gateway.ProjectMCPRenameError("Only servers defined in the project manifest can be renamed")
		}
		for existing := range plan.Entries {
			if existing != old && strings.EqualFold(existing, name) {
				return gateway.ProjectMCPRenameError(fmt.Sprintf("MCP server name %q is already in use", name))
			}
		}
		if _, enabled := project.MCP.Enabled[name]; old != name && enabled {
			return gateway.ProjectMCPRenameError(fmt.Sprintf("MCP server name %q already has an enabled setting", name))
		}
		key := strings.ToLower(name)
		if destinations[key] {
			return gateway.ProjectMCPRenameError(fmt.Sprintf("MCP server name %q is already in use", name))
		}
		destinations[key] = true
	}
	return manifest.RenameMCPServers(root, names)
}

func ensureFoldedMCPLock(root, workspace string) error {
	if paths.FoldedPathBase(root, workspace) == root {
		return nil
	}
	if _, err := os.Lstat(paths.LockPath(root)); !errors.Is(err, os.ErrNotExist) {
		return err
	}
	return lockfile.Init(root, filepath.Base(workspace), "0.0.1")
}
