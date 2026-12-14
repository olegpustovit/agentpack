package cli

import (
	"cmp"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"os"
	"os/signal"
	"path/filepath"
	"runtime"
	"slices"
	"strconv"
	"syscall"

	"github.com/olegpustovit/agentpack/internal/gateway"
	"github.com/olegpustovit/agentpack/internal/gateway/mesh"
	"github.com/olegpustovit/agentpack/internal/harness"
	"github.com/olegpustovit/agentpack/internal/harness/omp"
	"github.com/olegpustovit/agentpack/internal/harness/registry"
	"github.com/olegpustovit/agentpack/internal/lockfile"
	"github.com/olegpustovit/agentpack/internal/manifest"
	"github.com/olegpustovit/agentpack/internal/mcp"
	"github.com/olegpustovit/agentpack/internal/mode"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/paths"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/staging"
	packSync "github.com/olegpustovit/agentpack/internal/sync"
	"golang.org/x/sync/errgroup"
	"golang.org/x/term"
)

func (runner Runner) runSessionWorker(ctx context.Context, arguments []string) (code int, result error) {
	var ready bool
	defer func() {
		if !ready && result != nil {
			network.WriteWorkerStartupError(runner.Stdout, result)
		}
	}()
	if err := noArgs(arguments); err != nil {
		return 2, err
	}
	decoder := json.NewDecoder(io.LimitReader(runner.Stdin, 1<<20))
	decoder.DisallowUnknownFields()
	var launch network.WorkerLaunch
	if err := decoder.Decode(&launch); err != nil {
		return 2, errors.New("invalid private worker launch specification")
	}
	if decoder.Decode(new(any)) != io.EOF {
		return 2, errors.New("worker requires exactly one launch specification")
	}
	home, err := paths.UserAgentpackHome()
	if err != nil {
		return 1, err
	}
	ctx, stop := signal.NotifyContext(ctx, os.Interrupt, syscall.SIGTERM)
	defer stop()
	return network.RunWorker(ctx, home, Version, launch, func(id string) error {
		_, err := fmt.Fprintln(runner.Stdout, id)
		ready = err == nil
		return err
	})
}

func (runner Runner) runGateway(ctx context.Context, invocation Invocation) (int, error) {
	arguments := invocation.Args
	if len(arguments) > 0 && arguments[0] == "sharing" {
		return runner.runSharing(ctx, arguments[1:])
	}
	if len(arguments) == 0 {
		return 2, errors.New("expected gateway serve, install, uninstall, start, stop, restart, status, stop-agents, passwd, user, or reset-owner")
	}
	home, err := paths.UserAgentpackHome()
	if err != nil {
		return 1, err
	}
	if arguments[0] == "vault-init" {
		if len(arguments) < 3 {
			return 2, errors.New("expected gateway vault-init PROVISION_FILE NODE_ID [NODE_ID...]")
		}
		if err := mesh.InitializeVaultProvision(ctx, home, arguments[1], arguments[2:]); err != nil {
			return 1, err
		}
		return 0, nil
	}
	if arguments[0] == "vault-finish-login" {
		if len(arguments) != 2 || arguments[1] == "" {
			return 2, errors.New("expected gateway vault-finish-login LOGIN_ID")
		}
		body, err := gateway.NodeRequest(ctx, home, http.MethodPost, "/api/mcp/logins/"+url.PathEscape(arguments[1])+"/finish")
		if err != nil {
			return 1, err
		}
		if _, err := fmt.Fprintln(runner.Stdout, string(body)); err != nil {
			return 1, err
		}
		return 0, nil
	}
	if arguments[0] == "vault-finish-rotation" || arguments[0] == "vault-seal-mcp" {
		if len(arguments) != 2 || arguments[1] == "" || arguments[1] == "." || arguments[1] == ".." {
			return 2, fmt.Errorf("expected gateway %s CREDENTIAL_ID", arguments[0])
		}
		action := "finish-rotation"
		if arguments[0] == "vault-seal-mcp" {
			action = "seal"
		}
		body, err := gateway.NodeRequest(ctx, home, http.MethodPost, "/api/mcp/credentials/"+url.PathEscape(arguments[1])+"/"+action)
		if err != nil {
			return 1, err
		}
		if _, err := fmt.Fprintln(runner.Stdout, string(body)); err != nil {
			return 1, err
		}
		return 0, nil
	}
	if arguments[0] == "main" {
		return runner.runGatewayMain(ctx, home, arguments[1:], boolFlag(invocation, "empty"))
	}
	if arguments[0] == "join" {
		return runner.runGatewayJoin(ctx, home, arguments[1:])
	}
	if arguments[0] == "desktop-url" || arguments[0] == "desktop-enable" {
		return runner.runDesktopGateway(ctx, home, arguments[0], arguments[1:])
	}
	if arguments[0] == "whoami" || arguments[0] == "passwd" || arguments[0] == "user" || arguments[0] == "reset-owner" {
		return runner.runGatewayAccounts(ctx, home, arguments)
	}
	executable, err := os.Executable()
	if err != nil {
		return 1, err
	}
	action, args := arguments[0], arguments[1:]
	address := ""
	if action == "serve" {
		address = stringFlag(invocation, "listen")
	}
	if err = noArgs(args); err != nil {
		return 2, err
	}
	switch action {
	case "serve":
		return runner.serveGateway(ctx, home, executable, address)
	case "install", "uninstall":
		if action == "uninstall" {
			return runner.runNetworkService(ctx, []string{action})
		}
		if !gatewayServiceAvailable(ctx, runtime.GOOS) {
			if err := ctx.Err(); err != nil {
				return 1, err
			}
			switch runtime.GOOS {
			case "darwin":
				return 1, errors.New("launchd GUI session unavailable; log in to macOS as this user before installing the gateway service")
			case "linux":
				return 1, errors.New("systemd user manager unavailable in this network namespace; run gateway start for a detached gateway")
			case "windows":
				return 1, errors.New("Windows Task Scheduler unavailable; run gateway start for a detached gateway")
			default:
				return 1, fmt.Errorf("gateway user services are unsupported on %s", runtime.GOOS)
			}
		}
		if err := runner.startGatewayService(ctx, home, action); err != nil {
			return 1, err
		}
		return 0, runner.printGatewayClaim(ctx, home)
	case "restart":
		if err := scheduleGatewayRestart(home, executable); err != nil {
			return 1, err
		}
		fmt.Fprintln(runner.Stdout, "Gateway restart scheduled")
		return 0, nil
	case "restart-after-update":
		// The public deployment owns its unit, fixed listener and service environment.
		if deployedGatewayUnit() {
			if err := runner.restartDeployedGateway(ctx, home); err != nil {
				return 1, err
			}
			return 0, nil
		}
		waitForRestartCaller(ctx)
		if _, err := gateway.NodeRequest(ctx, home, "GET", "/healthz"); err == nil {
			if err := gateway.StopGateway(ctx, home); err != nil {
				return 1, err
			}
		}
		return 0, runner.startGatewayOrFallBack(ctx, home, executable)
	case "start":
		if err := runner.startGateway(ctx, home, executable); err != nil {
			return 1, err
		}
		return 0, runner.printGatewayClaim(ctx, home)
	case "stop":
		if gatewayServiceAvailable(ctx, runtime.GOOS) {
			return runner.runNetworkService(ctx, []string{"stop"})
		}
		if err := gateway.SetGatewayEnabled(home, false); err != nil {
			return 1, err
		}
		if _, err := gateway.NodeRequest(ctx, home, "GET", "/healthz"); err == nil {
			if err := gateway.StopGateway(ctx, home); err != nil {
				return 1, err
			}
		}
		fmt.Fprintln(runner.Stdout, `{"stopping":true}`)
		return 0, nil
	case "status", "stop-agents":
		method, path := "GET", "/api/sessions"
		if action == "stop-agents" {
			method, path = "POST", "/api/node/stop-agents"
		}
		data, err := gateway.NodeRequest(ctx, home, method, path)
		if err != nil {
			if action == "status" && errors.Is(err, os.ErrNotExist) {
				fmt.Fprintln(runner.Stdout, `{"running":false}`)
				return 1, gateway.ErrGatewayNotRunning
			}
			return 1, err
		}
		fmt.Fprintln(runner.Stdout, string(data))
		if action == "status" {
			return 0, runner.printGatewayClaim(ctx, home)
		}
		return 0, nil
	default:
		return 2, fmt.Errorf("unknown gateway action %q", action)
	}
}

func (runner Runner) startRemoteSession(ctx context.Context, home, executable string, info session.SessionInfo, forkSessionID string) (string, error) {
	if info.Transport == "shell" {
		program, arguments := loginShell(ctx)
		return network.StartWorker(ctx, home, executable, network.WorkerLaunch{
			Transport: info.Transport, Program: program, Arguments: arguments,
			Directory: info.Directory, Environment: append(os.Environ(), "TERM=xterm-256color", "SHELL="+program),
			Rows: 24, Columns: 80, Session: info,
		})
	}
	target, ok := harness.ParseLauncher(info.Harness)
	if !ok {
		return "", errors.New("unknown harness")
	}
	if !filepath.IsAbs(info.Directory) {
		return "", errors.New("folder must be absolute")
	}
	recent, err := network.Recent(home)
	if err != nil {
		return "", err
	}
	// The gateway has already authorized starts whose directory identity it supplied.
	// Verify that identity again before reading definitions or launching the worker.
	if info.FolderID != "" {
		identity, err := network.FolderIdentity(info.Directory)
		if err != nil || !network.SameFolder(info.FolderID, identity) {
			return "", errors.New("folder has changed before launch")
		}
	}
	browserStart := info.FolderID != "" && info.StartedBy != nil && info.StartedBy.CanStartNewFolder()
	known := false
	for _, entry := range recent {
		if entry.Directory == info.Directory {
			identity, err := network.FolderIdentity(info.Directory)
			if err != nil {
				return "", err
			}
			if !network.SameFolder(entry.FolderID, identity) {
				if browserStart {
					break
				}
				return "", errors.New("folder has changed; launch an agent locally before starting it remotely")
			}
			known = true
			info.DefinitionRoot = cmp.Or(info.DefinitionRoot, entry.DefinitionRoot)
			break
		}
	}
	// A fresh worktree has no launch yet: git must list it for a main folder launched here, whose
	// definition root it then shares.
	if !known {
		main, err := gateway.WorktreeMain(ctx, home, info.Directory)
		for _, entry := range recent {
			if err != nil {
				break
			}
			if entry.Directory == main && entry.FolderID != "" {
				if identity, err := network.FolderIdentity(main); err == nil && network.SameFolder(entry.FolderID, identity) {
					known = true
					info.DefinitionRoot = cmp.Or(info.DefinitionRoot, entry.DefinitionRoot, main)
				}
				break
			}
		}
	}
	if !known && !browserStart {
		return "", errors.New("folder has not been used before; launch an agent locally before starting it remotely")
	}
	definition, binding, err := network.ProjectDefinition(home, info.Directory, true)
	if err != nil {
		return "", err
	}
	if definition != "" || binding != "" {
		info.DefinitionRoot = firstNonEmpty(definition, binding)
	}
	if info.DefinitionRoot == "" {
		pack, err := resolveInvocationContext(Invocation{Global: Global{WorkspaceRoot: info.Directory}}, true)
		if err != nil {
			return "", err
		}
		if pack.DefinitionRoot != pack.WorkspaceRoot {
			info.DefinitionRoot = pack.DefinitionRoot
		}
	}
	// A folder that holds its own agentpack.toml records no separate definition root. The worker
	// then stages and launches from the folder itself, so the pre-launch sync must use it too; an
	// empty root would stage the gateway's working directory and leave the agent's home unbuilt.
	definitionRoot := info.DefinitionRoot
	if definitionRoot == "" {
		definitionRoot = info.Directory
	}
	stageInWorker := false
	if info.Transport == "acp" {
		stage := func(ctx context.Context) error {
			_, _, err := runner.Service.SyncForLaunchOptions(ctx, definitionRoot, packSync.SyncOptions{
				Mode: cmp.Or(info.Mode, mode.DefaultName), Target: &target, WorkspaceRoot: info.Directory,
			})
			return err
		}
		agent, err := registry.ByTarget(target)
		if err != nil {
			return "", err
		}
		stageInWorker = agent.ACPStageAtSession && os.Getenv("AGENTPACK_TEST_ACP") == ""
		if !stageInWorker {
			if _, statErr := os.Stat(executable); statErr == nil && os.Getenv("AGENTPACK_FULL_VERIFY") != "1" {
				err = prepareRemoteACP(ctx, stage, agent.PrepareACP)
			} else {
				err = stage(ctx)
			}
			if err != nil {
				return "", err
			}
		}
	}
	arguments := []string{"--workspace", info.Directory}
	if info.DefinitionRoot != "" {
		arguments = append(arguments, "--definition-root", info.DefinitionRoot)
	}
	if info.Mode != "" {
		arguments = append(arguments, "--mode", info.Mode)
	}
	arguments = append(arguments, info.Harness)
	return network.StartWorker(ctx, home, executable, network.WorkerLaunch{Transport: info.Transport, StageInWorker: stageInWorker, ForkSessionID: forkSessionID, Program: executable, Arguments: arguments, Directory: info.Directory, Environment: append(os.Environ(), "AGENTPACK_SESSION_WORKER=1"), Rows: 24, Columns: 80, Session: info})
}

// The adapter cache and project stage are independent. The worker sees the published generation.
func prepareRemoteACP(ctx context.Context, stage, adapter func(context.Context) error) error {
	group, ctx := errgroup.WithContext(ctx)
	group.Go(func() error { return stage(ctx) })
	group.Go(func() error { return adapter(ctx) })
	return group.Wait()
}

func (runner Runner) launchManaged(ctx context.Context, packContext paths.Context, invocation Invocation, arguments []string) (int, error) {
	// Embedded callers and the inner launch retain the existing launch contract.
	if os.Getenv("AGENTPACK_SESSION_WORKER") == "1" || runner.Stdin != os.Stdin || runner.Stdout != os.Stdout {
		return runner.launch(ctx, packContext, invocation)
	}
	home, err := paths.UserAgentpackHome()
	if err != nil {
		return 1, err
	}
	executable, err := os.Executable()
	if err != nil {
		return 1, err
	}
	if err = gateway.EnsureNode(ctx, home, executable); err != nil {
		if errors.Is(err, gateway.ErrGatewayDisabled) {
			return runner.launch(ctx, packContext, invocation)
		}
		fmt.Fprintf(runner.Stderr, "warning: shared gateway unavailable (%v); continuing with a local session\n", err)
		return runner.launch(ctx, packContext, invocation)
	}
	if !term.IsTerminal(int(os.Stdin.Fd())) || !term.IsTerminal(int(os.Stdout.Fd())) {
		runner.Launch = func(process *os.Process) (func(), error) {
			cleanup, err := gateway.RegisterPresence(home, Version, session.SessionInfo{Directory: packContext.WorkspaceRoot, DefinitionRoot: packContext.DefinitionRoot, Harness: invocation.Command, Mode: invocation.Global.Mode}, process)
			if err != nil {
				fmt.Fprintf(runner.Stderr, "warning: could not register native-stdio session: %v\n", err)
				return nil, nil
			}
			return cleanup, nil
		}
		return runner.launch(ctx, packContext, invocation)
	}
	columns, rows, err := network.ConsoleSize(os.Stdin, os.Stdout)
	if err != nil {
		return 1, err
	}
	directory, err := os.Getwd()
	if err != nil {
		return 1, err
	}
	cliActor := session.LocalActor("cli")
	info := session.SessionInfo{Directory: packContext.WorkspaceRoot, DefinitionRoot: packContext.DefinitionRoot, Harness: invocation.Command, Mode: invocation.Global.Mode, StartedBy: &cliActor}
	// tmux pane closure sends SIGHUP; let the local attachment stop its worker.
	ctx, stop := signal.NotifyContext(ctx, syscall.SIGHUP, syscall.SIGTERM)
	defer stop()
	id, err := network.StartWorker(ctx, home, executable, network.WorkerLaunch{Program: executable, Arguments: arguments, Directory: directory, Environment: append(os.Environ(), "AGENTPACK_SESSION_WORKER=1"), Rows: uint16(rows), Columns: uint16(columns), Session: info})
	if err != nil {
		return 1, err
	}
	fmt.Fprintf(runner.Stderr, "agentpack: session %s; local and browser input are shared\n", id)
	if url, err := gateway.GatewayURL(home); err == nil {
		fmt.Fprintln(runner.Stderr, "agentpack: browser "+url+" (sign in or claim the gateway)")
	}
	return network.RunTerminal(ctx, home, id, os.Stdin, runner.Stdout)
}

func (runner Runner) runSessionSignal(arguments []string) (int, error) {
	if len(arguments) != 1 {
		return 2, errors.New("session-signal requires a process ID")
	}
	pid, err := strconv.ParseUint(arguments[0], 10, 32)
	if err != nil || pid == 0 {
		return 2, errors.New("invalid session process ID")
	}
	if err := network.SignalConsole(uint32(pid)); err != nil {
		return 1, err
	}
	return 0, nil
}

func (runner Runner) serveGateway(ctx context.Context, home, executable, address string) (int, error) {
	// An agent may have started this gateway: its shared secrets must not reach other sessions.
	network.DropSharedEnv()
	ctx, cancel := signal.NotifyContext(ctx, os.Interrupt, syscall.SIGTERM)
	defer cancel()
	// launchd, systemd and whatever process started it at boot can hand the gateway a minimal PATH,
	// which hides the agents and Node.js its chats launch. The login shell's PATH comes first, then a
	// POSIX login shell's: fish, say, never reads /etc/profile.d, where Nix adds its profile. Each is
	// prepended, so the POSIX shell goes first in this list.
	// The login shell inherits this PATH, so a restarted gateway would double it every time without
	// mergePath, until spawning a chat fails with "argument list too long".
	shell, _ := loginShell(ctx)
	for _, login := range slices.Compact([]string{"/bin/sh", shell}) {
		if path := loginShellPath(ctx, login); path != "" {
			os.Setenv("PATH", mergePath(path, os.Getenv("PATH")))
		}
	}
	options := gateway.GatewayOptions{AgentSettings: &omp.NetworkSettings{}, Home: home, Address: address, PublicURL: os.Getenv("AGENTPACK_PUBLIC_URL"), Assets: gateway.WebAssets(), Version: Version}
	options.VaultProvisionFile = os.Getenv("AGENTPACK_VAULT_PROVISION_FILE")
	options.StageVaultReadiness = os.Getenv("AGENTPACK_STAGE_VAULT_READINESS") == "1"
	options.Start = func(ctx context.Context, info session.SessionInfo, forkSessionID string) (string, error) {
		return runner.startRemoteSession(ctx, home, executable, info, forkSessionID)
	}
	options.Update = runner.updateGateway
	options.Packages = func(ctx context.Context, directory string) (network.ProjectContents, error) {
		packContext, err := resolveInvocationContext(Invocation{Global: Global{WorkspaceRoot: directory}}, true)
		if err != nil {
			return network.ProjectContents{}, err
		}
		locked, err := lockfile.LoadFromPath(paths.LockPath(packContext.DefinitionRoot))
		if err != nil && !errors.Is(err, os.ErrNotExist) {
			return network.ProjectContents{}, err
		}
		project, err := manifest.Load(packContext.DefinitionRoot)
		if err != nil {
			return network.ProjectContents{}, err
		}
		plan, planErr := staging.CollectMCPPlan(packContext.WorkspaceRoot, locked, project, nil)
		var logins mcp.ProjectLogins
		if planErr == nil {
			logins, _ = mcp.ReadProjectLogins(packContext.DefinitionRoot)
			recorded := make(map[string]mcp.LockedServer, len(locked.MCPServers))
			for _, server := range locked.MCPServers {
				recorded[server.Name] = server
			}
			locked.MCPServers = nil
			for _, name := range plan.Entries.Names() {
				server := mcp.Describe(name, plan.Entries[name])
				if previous, ok := recorded[name]; ok && server.Definition == previous.Definition {
					server = previous
				}
				locked.MCPServers = append(locked.MCPServers, server)
			}
		}
		contents := projectContents(locked, project)
		for i := range contents.MCP {
			server := &contents.MCP[i]
			if entry, ok := plan.Entries[server.Name]; ok {
				server.Source = string(entry.Source)
				server.Module = entry.Module
				server.Disabled = entry.Server.Disabled != nil && *entry.Server.Disabled
				server.URL = mcp.LoginURL(entry.Server)
				server.Login, server.ProjectLogin = logins.ForServer(server.Name, entry)
				if entry.Server.Type != nil && server.URL != "" {
					server.Transport = *entry.Server.Type
				}
			}
		}
		return contents, nil
	}
	options.ProjectMCPLogin = func(ctx context.Context, directory, url, credential string) error {
		packContext, err := resolveInvocationContext(Invocation{Global: Global{WorkspaceRoot: directory}}, true)
		if err != nil {
			return err
		}
		path, err := paths.ProjectMCPLoginsPath(packContext.DefinitionRoot)
		if err != nil {
			return err
		}
		_, release, err := packSync.LockDefinition(ctx, packContext.DefinitionRoot)
		if err != nil {
			return err
		}
		defer release()
		return mcp.SaveProjectLogin(path, url, credential)
	}
	options.SaveProject = runner.saveNetworkProject
	options.ReadProjectMCP = readProjectMCP
	options.Install = runner.installNetworkPackage
	options.InstallMCP = runner.installNetworkMCP
	var err error
	options.Library, err = runner.networkLibrary(home)
	if err != nil {
		return 1, err
	}
	serveErr := gateway.ServeGateway(ctx, options)
	return 0, errors.Join(serveErr, options.Library.Store.Close())
}
