package network

import (
	"bufio"
	"bytes"
	"cmp"
	"context"
	"crypto/sha256"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"strings"
	"sync"
	"sync/atomic"
	"time"

	sdkacp "github.com/coder/acp-go-sdk"
	"github.com/olegpustovit/agentpack/internal/acp"
	"github.com/olegpustovit/agentpack/internal/acp/acptest"
	"github.com/olegpustovit/agentpack/internal/crew"
	"github.com/olegpustovit/agentpack/internal/harness"
	base "github.com/olegpustovit/agentpack/internal/harness"
	"github.com/olegpustovit/agentpack/internal/harness/registry"
	"github.com/olegpustovit/agentpack/internal/manifest"
	"github.com/olegpustovit/agentpack/internal/mcp"
	"github.com/olegpustovit/agentpack/internal/mode"
	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/paths"
	"github.com/olegpustovit/agentpack/internal/session"
	packSync "github.com/olegpustovit/agentpack/internal/sync"
)

func startACPConversation(ctx context.Context, launch WorkerLaunch, sessionDir string, conv *ConversationSession) (conversation *ConversationSession, cleanup func(), result error) {
	log := conv.Log
	defer func() {
		if result != nil {
			closeACPEventLog(log)
		}
		if conversation != nil {
			conversation.sessionID = filepath.Base(sessionDir)
		}
	}()
	if err := paths.EnsurePrivateDirectory(sessionDir); err != nil {
		return nil, nil, fmt.Errorf("protect ACP session directory: %w", err)
	}
	// A restart must not offer the previous agent's bindings during its handshake.
	if launch.Session.CodeMode {
		if err := os.Remove(filepath.Join(sessionDir, mcp.CodeServersFile)); err != nil && !os.IsNotExist(err) {
			return nil, nil, err
		}
	}
	fixtureMode := ""
	if launch.Purpose != crew.Purpose {
		fixtureMode = os.Getenv("AGENTPACK_TEST_ACP")
	}
	switch fixtureMode {
	case "1":
		if launch.ForkSessionID != "" {
			return nil, nil, errors.New("forking is unavailable in ACP fixture mode")
		}
		fixture := os.Getenv("AGENTPACK_TEST_ACP_FIXTURE")
		if fixture == "" {
			return nil, nil, errors.New("AGENTPACK_TEST_ACP_FIXTURE is required")
		}
		entries, err := loadEventLogFixtureEntries(fixture)
		if err != nil {
			return nil, nil, err
		}
		if len(log.Snapshot()) == 0 {
			for _, entry := range entries {
				log.Append(entry.Kind, entry.TS, entry.Payload)
			}
		}
		conv.broker = acp.NewBroker(nil, nil, nil, nil)
		return conv, func() { closeACPEventLog(log) }, nil
	case "2":
		fixture := os.Getenv("AGENTPACK_TEST_ACP_FIXTURE")
		if fixture == "" {
			return nil, nil, errors.New("AGENTPACK_TEST_ACP_FIXTURE is required")
		}
		entries, err := loadEventLogFixtureEntries(fixture)
		if err != nil {
			return nil, nil, err
		}
		return startACPReplayAgent(ctx, launch, sessionDir, entries, conv)
	}

	target, err := HarnessTarget(launch.Session.Harness)
	if err != nil {
		return nil, nil, err
	}
	harness, err := registry.ByTarget(target)
	if err != nil {
		return nil, nil, err
	}
	done := startStep(ctx, "acp_launch_context")
	launchCtx, err := workerLaunchContext(launch)
	done(err)
	if err != nil {
		return nil, nil, err
	}
	launchCtx.AgentpackTools = launch.Session.Tools && launch.tools.token != ""
	launchCtx.ReplaceSubagents = launchCtx.AgentpackTools && !launch.Session.KeepNativeSubagents
	// Without agentpack tools there is no code mode, so the agent keeps its own tools.
	launchCtx.CodeMode = launchCtx.AgentpackTools && launch.Session.ReplaceShell
	var stageDone <-chan error
	if launch.StageInWorker {
		if !harness.ACPStageAtSession {
			return nil, nil, errors.New("ACP adapter requires staging before startup")
		}
		stageCtx, cancelStage := context.WithCancel(ctx)
		staged := make(chan error, 1)
		stageDone = staged
		go func() {
			defer close(staged)
			service := packSync.NewService()
			_, _, err := service.SyncForLaunchOptions(stageCtx, launchCtx.ProjectRoot, packSync.SyncOptions{
				Mode: launchCtx.Mode.Name(), Target: &target, WorkspaceRoot: launchCtx.WorkspaceRoot,
			})
			staged <- err
		}()
		defer func() {
			cancelStage()
			<-staged
		}()
	}
	done = startStep(ctx, "acp_adapter")
	acpLaunch, err := harness.LaunchACP(launchCtx)
	done(err)
	if err != nil {
		return nil, nil, err
	}
	if launch.Purpose == crew.Purpose {
		if err := ctx.Err(); err != nil {
			return nil, nil, err
		}
		acpLaunch.Cmd.Dir = launchCtx.WorkspaceRoot
		release, err := launch.crew.Isolate(ctx, acpLaunch.Cmd, launchCtx.WorkspaceRoot, launchCtx.Crew.Home, launch.tools.URL)
		if release != nil {
			acpLaunch.Release = func() error {
				if release() != nil {
					return errors.New("crew process isolation cleanup failed")
				}
				return nil
			}
		}
		if err != nil || release == nil {
			releaseACP(ctx, launch.Session.ID, acpLaunch.Release)
			return nil, nil, errors.New("crew process isolation failed")
		}
		acpLaunch.Cmd.WaitDelay = 2 * time.Second
	}
	return startACPAgentProcess(ctx, launch, launchCtx, harness.Target, acpLaunch, sessionDir, conv, stageDone)
}

func startACPReplayAgent(ctx context.Context, launch WorkerLaunch, sessionDir string, entries []acp.LogEntry, conv *ConversationSession) (*ConversationSession, func(), error) {
	log := conv.Log
	workspace := launch.Session.Directory
	if workspace == "" {
		workspace = launch.Directory
	}

	prompter := &acpPrompter{log: log, sessionDir: sessionDir, harness: launch.Session.Harness}
	broker := prompter.broker()
	conv.mu.Lock()
	conv.broker = broker
	conv.workspace = workspace
	conv.agentExited = false
	replaying := launch.Session.AgentSessionID != "" && conv.lastSeq > 0
	conv.mu.Unlock()
	log.SetReplaying(replaying)
	defer log.SetReplaying(false)
	client := acp.NewHarnessClient(workspace, log, broker)
	client.AutoApprove = conv.BypassingPermissions
	client.StoreImage = conv.storeImage
	client.SuppressUserEcho = prompter.suppressUserEcho
	agent := acptest.NewReplayAgent(entries)
	c2aR, c2aW := io.Pipe()
	a2cR, a2cW := io.Pipe()
	clientConn := client.NewClientSideConnection(c2aW, a2cR)
	agentConn := sdkacp.NewAgentSideConnection(agent, a2cW, c2aR)
	agent.SetConnection(agentConn)
	prompter.mu.Lock()
	prompter.conn = clientConn
	prompter.mu.Unlock()
	ctx, cancel := context.WithCancel(ctx)
	cleanup := func() {
		cancel()
		if client.Terminals != nil {
			_ = client.Terminals.Close()
		}
		_ = c2aW.Close()
		_ = a2cW.Close()
		_ = c2aR.Close()
		_ = a2cR.Close()
		finishACPConversation(ctx, conv, client, clientConn)
	}
	setup, err := initializeACPSession(ctx, clientConn, workspace, launch.Session.AgentSessionID, launch.ForkSessionID, "", launch.tools, nil)
	log.SetReplaying(false)
	if err != nil {
		cleanup()
		return nil, nil, err
	}
	prompter.ready(setup)
	launch.Session.AgentSessionID = setup.AgentSessionID
	conv.agentVersion = setup.InitInfo.AgentVersion
	conv.agentSessionID = setup.AgentSessionID
	conv.SetConfigOptions(setup.ConfigOptions)
	conv.SetModes(setup.Modes)
	conv.SetAgentCapabilities(setup.AgentCapabilities)
	return conv, cleanup, nil
}

func startACPAgentProcess(ctx context.Context, launch WorkerLaunch, launchCtx base.LaunchContext, target base.Target, acpLaunch base.ACPLaunch, sessionDir string, conv *ConversationSession, stageDone <-chan error) (*ConversationSession, func(), error) {
	log := conv.Log
	release := acpLaunch.Release
	defer func() { releaseACP(ctx, launch.Session.ID, release) }()
	cmd := acpLaunch.Cmd
	if cmd == nil {
		return nil, nil, errors.New("harness ACP launch returned nil command")
	}
	restricted := launch.Purpose == crew.Purpose
	workspace := launchCtx.WorkspaceRoot
	stderr := &diagnosticStderr{}
	var adapterStderr io.Writer = io.Discard
	if !restricted {
		adapterStderr = io.MultiWriter(os.Stderr, stderr)
		defer func() {
			if event := obs.From(ctx); event != nil {
				event.Set("stderr", stderr.Redacted())
			}
		}()
	}
	prompter := &acpPrompter{log: log, sessionDir: sessionDir, harness: launch.Session.Harness, historyFailure: acpLaunch.HistoryFailure}
	// A fresh agent on a chat with history took it over from another agent: it gets that history once.
	reader := ""
	if launch.Session.Tools && launch.tools.token != "" {
		reader = launch.Session.ID
	}
	if launch.Session.AgentSessionID == "" && launch.ForkSessionID == "" {
		prompter.handoff = handoffContext(log.Snapshot(), reader)
	}
	broker := prompter.broker()
	conv.mu.Lock()
	conv.broker = broker
	conv.historyFailure = acpLaunch.HistoryFailure
	conv.workspace = workspace
	conv.agentExited = false
	replaying := launch.Session.AgentSessionID != "" && conv.lastSeq > 0
	conv.mu.Unlock()
	log.SetReplaying(replaying)
	defer log.SetReplaying(false)
	client := acp.NewHarnessClient(workspace, log, broker)
	client.Restricted = restricted
	client.AutoApprove = conv.BypassingPermissions
	client.Refuse = acpLaunch.Refuse
	client.CodeModeDenied = acpLaunch.CodeModeDenied
	if !restricted {
		client.StoreImage = conv.storeImage
	}
	client.SuppressUserEcho = prompter.suppressUserEcho
	process, err := connectACP(ctx, launch, workspace, &acpLaunch, client, adapterStderr)
	if err != nil {
		closeACPEventLog(log)
		return nil, nil, err
	}
	stdinWriter, rewriter, clientConn := process.stdin, process.rewriter, process.conn
	agentOutR, agentOutW, clientInR, adaptDone := process.agentOutR, process.agentOutW, process.clientInR, process.adapted
	prompter.mu.Lock()
	prompter.conn = clientConn
	prompter.mu.Unlock()
	if err := process.start(); err != nil {
		closeACPEventLog(log)
		return nil, nil, err
	}
	if err := acpLaunch.Finished(); err != nil {
		_ = stdinWriter.Close()
		_ = cmd.Process.Kill()
		_ = cmd.Wait()
		_ = agentOutW.Close()
		<-adaptDone
		appendACPAgentExit(log)
		closeACPEventLog(log)
		_ = clientInR.Close()
		_ = process.clientInW.Close()
		return nil, nil, err
	}

	// The agent outlives the request that started it: a reload's has a 90 s deadline. Only the
	// handshake below stays bounded by it.
	request := ctx
	stopCrewWrite := func() bool { return false }
	if restricted {
		// SDK writes happen before it observes cancellation in its response wait.
		stopCrewWrite = context.AfterFunc(request, func() { _ = stdinWriter.Close() })
	}
	ctx, cancel := context.WithCancel(context.WithoutCancel(ctx))
	agentDone := make(chan struct{})
	var stopping atomic.Bool
	exitCode := &atomic.Int32{}
	exitCode.Store(-1)
	clearBridges := func() {
		if !launch.Session.CodeMode {
			return
		}
		if err := os.Remove(filepath.Join(sessionDir, mcp.CodeServersFile)); err != nil && !os.IsNotExist(err) {
			_, event := obs.Start(ctx, "worker", "remove_mcp_bindings")
			event.Fail(err)
			event.End()
		}
	}
	cleanup := func() {
		stopCrewWrite()
		stopping.Store(true)
		clearBridges()
		conv.setShell(nil)
		cancel()
		if client.Terminals != nil {
			_ = client.Terminals.Close()
		}
		// Release an SDK cancellation write before waiting for the rewriter mutex.
		_ = stdinWriter.Close()
		if rewriter != nil {
			_ = rewriter.Close()
		}
		_ = cmd.Process.Kill()
		<-agentDone
		_ = agentOutR.Close()
		_ = clientInR.Close()
		finishACPConversation(ctx, conv, client, clientConn)
	}
	releaseOnExit := release
	release = nil
	obs.Go("worker.acp_agent", func() {
		err := cmd.Wait()
		if cmd.ProcessState != nil {
			exitCode.Store(int32(cmd.ProcessState.ExitCode()))
		}
		_ = agentOutW.Close()
		<-adaptDone
		releaseACP(ctx, launch.Session.ID, releaseOnExit)
		if !stopping.Load() {
			name := "exit"
			if err != nil {
				name = "unexpected_exit"
			}
			_, event := obs.Start(ctx, "worker", name)
			event.Set("session_id", filepath.Base(sessionDir))
			event.Set("harness", launch.Session.Harness)
			event.Status = int(exitCode.Load())
			if !restricted {
				event.Set("stderr", stderr.Redacted())
			}
			event.Fail(err)
			event.End()
		}
		clearBridges()
		appendACPAgentExit(log)
		cancel()
		close(agentDone)
	})

	var repairNotice string
	beforeSession := func(initCtx context.Context, initialize sdkacp.InitializeResponse) error {
		if stageDone != nil {
			select {
			case err := <-stageDone:
				if err != nil {
					return fmt.Errorf("stage ACP session: %w", err)
				}
			case <-initCtx.Done():
				return initCtx.Err()
			}
		}
		if acpLaunch.PrepareSession != nil {
			rewrite, err := acpLaunch.PrepareSession()
			if err != nil {
				return err
			}
			rewriter.mu.Lock()
			acpLaunch.Rewrite = rewrite
			rewriter.mu.Unlock()
		}
		if id := cmp.Or(launch.Session.AgentSessionID, launch.ForkSessionID); acpLaunch.RepairSession != nil && id != "" {
			done := startStep(initCtx, "acp_repair_history")
			var err error
			repairNotice, err = acpLaunch.RepairSession(initCtx, id)
			done(err)
			if err != nil {
				return fmt.Errorf("repair native session history: %w", err)
			}
		}
		if launch.Session.CodeMode && launchCtx.AgentpackTools {
			if err := snapshotCodeServers(launchCtx, sessionDir, target); err != nil {
				return err
			}
		}
		if restricted {
			if !initialize.AgentCapabilities.McpCapabilities.Http {
				return errors.New("crew adapter requires HTTP MCP")
			}
			return nil
		}
		conv.configureACPGoal(initialize.Meta, prompter.pauseGoal)
		return nil
	}
	done := startStep(ctx, "acp_handshake")
	handshake, endHandshake := context.WithCancel(ctx)
	stopHandshake := context.AfterFunc(request, endHandshake)
	setup, err := initializeACPSession(handshake, clientConn, workspace, launch.Session.AgentSessionID, launch.ForkSessionID, acpLaunch.AuthenticateMethodID, launch.tools, beforeSession)
	stopHandshake()
	endHandshake()
	if restricted && err != nil {
		done(errors.New("crew ACP handshake failed"))
	} else {
		done(err)
	}
	log.SetReplaying(false)
	if repairNotice != "" {
		conv.logNotice("Recovered Codex conversation history", repairNotice)
		conv.historyRepaired = true
	}
	if err != nil {
		cleanup()
		return nil, nil, explainACPAuthRequired(err, target)
	}
	if setup.Replaced {
		// The agent lost (or never saved) its session: the new one gets the chat's transcript instead.
		prompter.handoff = handoffContext(log.Snapshot(), reader)
		_, event := obs.Start(ctx, "worker", "acp_session_replaced")
		event.Set("session_id", launch.Session.ID)
		event.End()
	}
	if restricted {
		if setup.AgentSessionID == "" {
			cleanup()
			return nil, nil, errors.New("crew adapter returned an empty ACP session ID")
		}
		client.BindRestrictedSession(sdkacp.SessionId(setup.AgentSessionID))
		conv.crewModel = setup.CrewModel
		conv.crewPrompt = func(ctx context.Context, blocks []sdkacp.ContentBlock) (sdkacp.PromptResponse, error) {
			return clientConn.Prompt(ctx, sdkacp.PromptRequest{SessionId: sdkacp.SessionId(setup.AgentSessionID), Prompt: blocks})
		}
	} else {
		conv.setShell(newChatShell(ctx, client, process.shellEnv, launch, launchCtx, target))
	}
	prompter.ready(setup)
	launch.Session.AgentSessionID = setup.AgentSessionID
	conv.stderr = stderr
	conv.agentExitCode = exitCode
	conv.agentVersion = setup.InitInfo.AgentVersion
	conv.agentSessionID = setup.AgentSessionID
	conv.SetConfigOptions(setup.ConfigOptions)
	conv.SetModes(setup.Modes)
	conv.SetAgentCapabilities(setup.AgentCapabilities)
	if acpLaunch.ClientPermissionBypass {
		conv.mu.Lock()
		conv.clientMode = "default"
		conv.mu.Unlock()
	}
	configureACPSteering(conv, prompter, acpLaunch, setup)
	if acpLaunch.UnpromptedUsageSettle > 0 {
		conv.SetUnpromptedUsageSettle(acpLaunch.UnpromptedUsageSettle)
	}
	return conv, cleanup, nil
}

func releaseACP(ctx context.Context, sessionID string, release func() error) {
	if release == nil {
		return
	}
	if err := release(); err != nil {
		_, event := obs.Start(ctx, "worker", "release_acp_launch")
		event.Set("session_id", sessionID)
		event.Fail(err)
		event.End()
	}
}

// acpProcess is an ACP adapter process wired to a client connection.
type acpProcess struct {
	cmd                  *exec.Cmd
	shellEnv             []string
	conn                 *sdkacp.ClientSideConnection
	stdin                io.WriteCloser
	rewriter             *rewriteStdin
	agentOutR, clientInR *io.PipeReader
	agentOutW, clientInW *io.PipeWriter
	adapted              chan struct{} // closed once the agent's stdout is forwarded to the end
	finished             func() error  // the launch's own completion, reported with a failed start
}

// connectACP wires launch's adapter process to client: the agent's stdin through the launch's
// rewrites (acpLaunch.Rewrite is read per line, so a later PrepareSession can replace it), its
// stdout through adaptAgentStdout into the client connection. start runs it.
func connectACP(ctx context.Context, launch WorkerLaunch, workspace string, acpLaunch *base.ACPLaunch, client *acp.HarnessClient, stderr io.Writer) (*acpProcess, error) {
	cmd := acpLaunch.Cmd
	agentOutR, agentOutW := io.Pipe()
	clientInR, clientInW := io.Pipe()
	cmd.Stdout, cmd.Stderr, cmd.Dir = agentOutW, stderr, workspace
	var shellEnv []string
	if !client.Restricted {
		shellEnv = workerAgentEnvironment(launch.Environment, cmd.Env, workspace)
		shellEnv = append(shellEnv, "AGENTPACK_TRACE="+obs.ParseTraceParent(obs.TraceParent(ctx)).ID)
		cmd.Env = shellEnv
		if launch.secretsHome != "" {
			cmd.Env = append(cmd.Env, agentSecretEnvironment(ctx, launch.secretsHome, launch.Session.ID)...)
		}
		base := launch.Environment
		if base == nil {
			base = os.Environ()
		}
		cmd.Env, shellEnv = markSessionEnv(base, cmd.Env), markSessionEnv(base, shellEnv)
	}
	stdin, err := cmd.StdinPipe()
	if err != nil {
		return nil, errors.Join(fmt.Errorf("open ACP adapter stdin: %w", err), acpLaunch.Finished())
	}
	rewriter := &rewriteStdin{w: stdin, rewrite: func(line []byte) []byte {
		if !client.Restricted {
			line = acp.AddSessionCapabilities(line)
		}
		if acpLaunch.Rewrite != nil {
			line = acpLaunch.Rewrite(line)
		}
		return line
	}}
	process := &acpProcess{cmd: cmd, shellEnv: shellEnv, stdin: stdin, rewriter: rewriter, agentOutR: agentOutR, agentOutW: agentOutW,
		clientInR: clientInR, clientInW: clientInW, adapted: make(chan struct{}), finished: acpLaunch.Finished}
	process.conn = client.NewClientSideConnection(rewriter, clientInR)
	go func() {
		defer close(process.adapted)
		adaptAgentStdout(agentOutR, clientInW, acpLaunch.AdaptAgent, client.Log)
	}()
	return process, nil
}

// start runs the process; a failure closes every pipe.
func (p *acpProcess) start() error {
	if err := p.cmd.Start(); err != nil {
		_ = p.stdin.Close()
		_ = p.agentOutR.Close()
		_ = p.agentOutW.Close()
		_ = p.clientInR.Close()
		_ = p.clientInW.Close()
		<-p.adapted
		return errors.Join(err, p.finished())
	}
	return nil
}

// startStep records how long one session start step took, so a slow start names its cause.
func startStep(ctx context.Context, name string) func(error) {
	_, event := obs.Start(ctx, "worker", name)
	return func(err error) {
		event.Fail(err)
		event.End()
	}
}

type acpSessionSetup struct {
	AgentSessionID string
	// Replaced is set when the agent no longer had the session the chat named, so a new one took its place.
	Replaced          bool
	ConfigOptions     json.RawMessage
	Modes             json.RawMessage
	CrewModel         string
	AgentCapabilities *session.AgentCapabilities
	InitInfo          base.ACPInitializeInfo
}

func agentCapabilitiesView(capabilities sdkacp.AgentCapabilities) *session.AgentCapabilities {
	view := &session.AgentCapabilities{LoadSession: capabilities.LoadSession}
	if capabilities.PromptCapabilities.Image {
		view.PromptCapabilities = &session.AgentPromptCapabilities{Image: true}
	}
	if capabilities.SessionCapabilities.Resume != nil || capabilities.SessionCapabilities.Fork != nil {
		session := &session.AgentSessionCapabilities{}
		if capabilities.SessionCapabilities.Resume != nil {
			session.Resume = &struct{}{}
		}
		if capabilities.SessionCapabilities.Fork != nil {
			session.Fork = &struct{}{}
		}
		view.SessionCapabilities = session
	}
	if !view.LoadSession && view.PromptCapabilities == nil && view.SessionCapabilities == nil {
		return nil
	}
	return view
}

func initializeACPClient(ctx context.Context, conn *sdkacp.ClientSideConnection, authenticateMethodID string, restricted bool) (sdkacp.InitializeResponse, error) {
	request := acp.InitializeRequest()
	if restricted {
		request.ClientCapabilities = sdkacp.ClientCapabilities{}
	}
	initialize, err := conn.Initialize(ctx, request)
	if err != nil {
		return sdkacp.InitializeResponse{}, fmt.Errorf("acp initialize: %w", err)
	}
	if authenticateMethodID != "" {
		found := false
		for _, method := range initialize.AuthMethods {
			switch {
			case method.Agent != nil && method.Agent.Id == authenticateMethodID:
				found = true
			case method.EnvVar != nil && method.EnvVar.Id == authenticateMethodID:
				found = true
			case method.Terminal != nil && method.Terminal.Id == authenticateMethodID:
				found = true
			}
		}
		if !found {
			return sdkacp.InitializeResponse{}, fmt.Errorf("acp authentication method %q was not advertised", authenticateMethodID)
		}
		if _, err := conn.Authenticate(ctx, sdkacp.AuthenticateRequest{MethodId: authenticateMethodID}); err != nil {
			return sdkacp.InitializeResponse{}, fmt.Errorf("acp authenticate: %w", err)
		}
	}
	return initialize, nil
}

func initializeACPSession(ctx context.Context, conn *sdkacp.ClientSideConnection, workspace, loadID, forkSessionID, authenticateMethodID string, tools chatTools, beforeSession func(context.Context, sdkacp.InitializeResponse) error) (acpSessionSetup, error) {
	initCtx, cancel := context.WithTimeout(ctx, 2*time.Minute)
	defer cancel()
	if loadID != "" && forkSessionID != "" {
		return acpSessionSetup{}, errors.New("ACP session cannot be resumed and forked at the same time")
	}
	initialize, err := initializeACPClient(initCtx, conn, authenticateMethodID, tools.name == crew.MCPName)
	if err != nil {
		return acpSessionSetup{}, err
	}
	if beforeSession != nil {
		if err := beforeSession(initCtx, initialize); err != nil {
			return acpSessionSetup{}, err
		}
	}
	setup := acpSessionSetup{
		AgentCapabilities: agentCapabilitiesView(initialize.AgentCapabilities),
		InitInfo:          base.ACPInitializeInfo{CapabilitiesMeta: initialize.AgentCapabilities.Meta},
	}
	if initialize.AgentInfo != nil {
		setup.InitInfo.AgentName = initialize.AgentInfo.Name
		setup.InitInfo.AgentVersion = initialize.AgentInfo.Version
	}
	servers := tools.servers(initialize.AgentCapabilities.McpCapabilities)
	if forkSessionID != "" {
		if initialize.AgentCapabilities.SessionCapabilities.Fork == nil {
			return acpSessionSetup{}, errors.New("acp agent does not advertise session.fork")
		}
		resp, err := conn.UnstableForkSession(initCtx, sdkacp.UnstableForkSessionRequest{
			SessionId:  sdkacp.SessionId(forkSessionID),
			Cwd:        workspace,
			McpServers: tools.unstableServers(initialize.AgentCapabilities.McpCapabilities),
		})
		if err != nil {
			return acpSessionSetup{}, fmt.Errorf("acp session/fork: %w", err)
		}
		setup.AgentSessionID = string(resp.SessionId)
		if setup.AgentSessionID == "" || setup.AgentSessionID == forkSessionID {
			return acpSessionSetup{}, errors.New("acp session/fork returned an invalid new session ID")
		}
		setup.ConfigOptions = marshalUnstableConfigOptions(resp.ConfigOptions)
		setup.Modes = marshalSessionModes(resp.Modes)
		// session/fork creates and opens the fork without replaying history; load it to populate the transcript.
		if initialize.AgentCapabilities.LoadSession {
			loaded, err := conn.LoadSession(initCtx, sdkacp.LoadSessionRequest{
				SessionId:  resp.SessionId,
				Cwd:        workspace,
				McpServers: servers,
			})
			if err != nil {
				return acpSessionSetup{}, fmt.Errorf("acp session/load after fork: %w", err)
			}
			if loaded.ConfigOptions != nil {
				setup.ConfigOptions = marshalConfigOptions(loaded.ConfigOptions)
			}
			if loaded.Modes != nil {
				setup.Modes = marshalSessionModes(loaded.Modes)
			}
		}
		return setup, nil
	}
	if loadID != "" {
		resp, err := conn.LoadSession(initCtx, sdkacp.LoadSessionRequest{
			SessionId:  sdkacp.SessionId(loadID),
			Cwd:        workspace,
			McpServers: servers,
		})
		if err == nil {
			setup.AgentSessionID = loadID
			setup.ConfigOptions = marshalConfigOptions(resp.ConfigOptions)
			setup.Modes = marshalSessionModes(resp.Modes)
			return setup, nil
		}
		// An adapter saves a session only after its first prompt, and a transcript can be deleted or
		// left on another machine; a chat must never be stuck on an ID its agent cannot find.
		var requestErr *sdkacp.RequestError
		if !errors.As(err, &requestErr) || requestErr.Code != resourceNotFound {
			return acpSessionSetup{}, fmt.Errorf("acp session/load: %w", err)
		}
		setup.Replaced = true
	}
	resp, err := conn.NewSession(initCtx, sdkacp.NewSessionRequest{
		Cwd:        workspace,
		McpServers: servers,
	})
	if err != nil {
		return acpSessionSetup{}, fmt.Errorf("acp session/new: %w", err)
	}
	setup.AgentSessionID = string(resp.SessionId)
	setup.ConfigOptions = marshalConfigOptions(resp.ConfigOptions)
	setup.Modes = marshalSessionModes(resp.Modes)
	if tools.name == crew.MCPName {
		for _, option := range resp.ConfigOptions {
			if choice := option.Select; choice != nil && (choice.Id == "model" || choice.Category != nil && *choice.Category == sdkacp.SessionConfigOptionCategoryModel) {
				setup.CrewModel = string(choice.CurrentValue)
				break
			}
		}
	}
	return setup, nil
}

// explainACPAuthRequired turns an agent's bare "Authentication required" into a sentence that names
// the agent and machine; the chat then offers to sign the agent in.
func explainACPAuthRequired(err error, target base.Target) error {
	if !authRequired(err) {
		return err
	}
	host, _ := os.Hostname()
	if host == "" {
		host = "this machine"
	}
	// The gateway reads this sentence from the worker's last line to offer a sign-in; see failStart.
	// No final period: the CLI's error renderer ends the sentence.
	return errors.New(base.DisplayName(target) + NotSignedIn + host)
}

// NotSignedIn joins an agent's name and a machine's in the start failure of an agent that needs a sign-in.
const NotSignedIn = " is not signed in on "

func marshalConfigOptions(opts []sdkacp.SessionConfigOption) json.RawMessage {
	if opts == nil {
		return nil
	}
	raw, err := json.Marshal(opts)
	if err != nil {
		return nil
	}
	return raw
}

func marshalUnstableConfigOptions(opts []sdkacp.UnstableSessionConfigOption) json.RawMessage {
	if opts == nil {
		return nil
	}
	raw, err := json.Marshal(opts)
	if err != nil {
		return nil
	}
	return raw
}

func marshalSessionModes(modes *sdkacp.SessionModeState) json.RawMessage {
	if modes == nil {
		return nil
	}
	return MustRawJSON(modes)
}

func HarnessTarget(name string) (base.Target, error) {
	if name == "" {
		return "", errors.New("ACP transport requires session harness")
	}
	if target, ok := base.ParseLauncher(name); ok {
		return target, nil
	}
	return base.ParseTarget(name)
}

func workerLaunchContext(launch WorkerLaunch) (base.LaunchContext, error) {
	workspace := launch.Session.Directory
	if workspace == "" {
		workspace = launch.Directory
	}
	if !filepath.IsAbs(workspace) {
		return base.LaunchContext{}, errors.New("workspace must be absolute")
	}
	if launch.Purpose == crew.Purpose {
		if launch.crew == nil || launch.crew.Isolate == nil || !crew.Supported(launch.Session.Harness) || launch.StageInWorker || launch.ForkSessionID != "" || launch.Session.AgentSessionID != "" {
			return base.LaunchContext{}, errors.New("invalid private crew launch")
		}
		return base.LaunchContext{WorkspaceRoot: workspace, Crew: &base.CrewLaunch{
			Adapter: launch.crew.Adapter, Native: launch.crew.Native, OAuthToken: launch.crew.OAuthToken,
			Home: filepath.Join(filepath.Dir(workspace), "home"), Model: launch.crewModel,
		}}, nil
	}
	definition := sessionDefinitionRoot(launch.Session.DefinitionRoot, workspace)
	modeName := launch.Session.Mode
	if modeName == "" {
		modeName = mode.DefaultName
	}
	effective, err := resolveWorkerMode(definition, modeName)
	if err != nil {
		return base.LaunchContext{}, err
	}
	return base.LaunchContext{
		ProjectRoot:   definition,
		WorkspaceRoot: workspace,
		Mode:          effective,
	}, nil
}

func resolveWorkerMode(definitionRoot, name string) (mode.Effective, error) {
	if name == mode.DefaultName {
		return mode.ImplicitEffective(), nil
	}
	project, err := manifest.Load(definitionRoot)
	if err != nil {
		return mode.Effective{}, err
	}
	definition, ok := project.ModeDefinition(name)
	if !ok {
		return mode.Effective{}, fmt.Errorf("unknown mode: %s", name)
	}
	return mode.NewEffective(name, definition, nil)
}

func workerAgentEnvironment(launchEnv, cmdEnv []string, workspace string) []string {
	merged := append([]string(nil), launchEnv...)
	if merged == nil {
		merged = os.Environ()
	}
	if cmdEnv != nil {
		merged = append(merged, cmdEnv...)
	}
	filtered := merged[:0]
	for _, entry := range merged {
		key, _, _ := strings.Cut(entry, "=")
		if strings.EqualFold(key, "AGENTPACK_SESSION_WORKER") || strings.EqualFold(key, "AGENTPACK_SESSION_ID") {
			continue
		}
		filtered = append(filtered, entry)
	}
	return append(withPWD(filtered, workspace), "AGENTPACK_SESSION=1")
}

func withPWD(env []string, directory string) []string {
	out := append([]string(nil), env...)
	replaced := false
	for i, entry := range out {
		key, _, _ := strings.Cut(entry, "=")
		if strings.EqualFold(key, "PWD") {
			out[i] = "PWD=" + directory
			replaced = true
			break
		}
	}
	if !replaced {
		out = append(out, "PWD="+directory)
	}
	return out
}

type rewriteStdin struct {
	mu      sync.Mutex
	carry   []byte
	w       io.Writer
	rewrite func([]byte) []byte
}

func (r *rewriteStdin) Write(p []byte) (int, error) {
	r.mu.Lock()
	defer r.mu.Unlock()
	n := len(p)
	data := append(r.carry, p...)
	for {
		i := bytes.IndexByte(data, '\n')
		if i < 0 {
			r.carry = data
			return n, nil
		}
		line := data[:i]
		data = data[i+1:]
		out := line
		if r.rewrite != nil {
			out = r.rewrite(line)
		}
		if _, err := r.w.Write(append(out, '\n')); err != nil {
			return n, err
		}
	}
}

func (r *rewriteStdin) Close() error {
	r.mu.Lock()
	defer r.mu.Unlock()
	if len(r.carry) == 0 {
		return nil
	}
	out := r.carry
	if r.rewrite != nil {
		out = r.rewrite(r.carry)
	}
	_, err := r.w.Write(append(out, '\n'))
	r.carry = nil
	return err
}
func appendACPAgentExit(log *acp.EventLog) {
	log.Append("agent_exit", time.Now().UnixMilli(), json.RawMessage(`{}`))
}
func finishACPConversation(ctx context.Context, conversation *ConversationSession, client *acp.HarnessClient, connection *sdkacp.ClientSideConnection) {
	conversation.mu.Lock()
	conversation.agentExited = true
	conversation.mu.Unlock()
	<-connection.Done()
	drain, cancel := context.WithTimeout(context.WithoutCancel(ctx), 5*time.Second)
	defer cancel()
	if err := client.DrainSessionUpdates(drain); err != nil {
		conversation.Log.MarkTruncated()
		_, event := obs.Start(ctx, "worker", "drain_conversation")
		event.Set("session_id", conversation.sessionID)
		event.Fail(err)
		event.End()
	}
	conversation.writes.Lock()
	defer conversation.writes.Unlock()
	closeACPEventLog(conversation.Log)
}

func closeACPEventLog(log *acp.EventLog) {
	if err := log.Close(); err != nil && err != session.ErrSessionArchived {
		fmt.Fprintln(os.Stderr, "warning: ACP conversation log could not be persisted")
	}
}

func adaptAgentStdout(r io.ReadCloser, w io.WriteCloser, adapt func([]byte) base.AgentAdaptResult, log *acp.EventLog) {
	adaptAgentStdoutWithDrainTimeout(r, w, adapt, log, maxACPFrameDrainTime)
}

func adaptAgentStdoutWithDrainTimeout(r io.ReadCloser, w io.WriteCloser, adapt func([]byte) base.AgentAdaptResult, log *acp.EventLog, drainTimeout time.Duration) {
	defer w.Close()
	defer func() { _, _ = io.Copy(io.Discard, r) }()
	reader := bufio.NewReaderSize(r, 64<<10)
	var writing sync.Mutex // Later rows share the pipe with agent lines
	write := func(lines [][]byte) error {
		writing.Lock()
		defer writing.Unlock()
		for _, forward := range lines {
			if _, err := w.Write(append(forward, '\n')); err != nil {
				return err
			}
		}
		return nil
	}
	for {
		line, oversized, err := readACPFrame(reader, r, drainTimeout)
		if oversized {
			log.MarkTruncated()
		}
		if err != nil && !errors.Is(err, io.EOF) {
			return
		}
		if !oversized && len(line) > 0 {
			// Everything goes down the one pipe the client reads, which logs it in wire order (P3.6).
			lines := [][]byte{line}
			if adapt != nil {
				result := adapt(line)
				lines = lines[:0]
				for _, kind := range result.Log {
					lines = append(lines, acp.AgentLogLine(kind.Kind, kind.Payload))
				}
				if result.Forward == nil {
					lines = append(lines, line)
				} else if len(result.Forward) > 0 {
					lines = append(lines, result.Forward)
				}
				if later := result.Later; later != nil {
					obs.Go("acp.adapt_later", func() {
						var rows [][]byte
						for _, kind := range later() {
							rows = append(rows, acp.AgentLogLine(kind.Kind, kind.Payload))
						}
						_ = write(rows) // the pipe closed: the agent is gone and so is the row's point
					})
				}
			}
			if write(lines) != nil {
				return
			}
		}
		if errors.Is(err, io.EOF) {
			return
		}
	}
}

const maxACPFrameBytes = 4 << 20

// The protocol is newline-framed; an oversized frame cannot retain this reader indefinitely.
const maxACPFrameDrainTime = 10 * time.Second

func readACPFrame(reader *bufio.Reader, source io.Closer, drainTimeout time.Duration) ([]byte, bool, error) {
	var line []byte
	oversized := false
	var drainTimer *time.Timer
	var drainMu sync.Mutex
	drainComplete := false
	stopDrain := func() {
		drainMu.Lock()
		drainComplete = true
		timer := drainTimer
		drainMu.Unlock()
		if timer != nil {
			timer.Stop()
		}
	}
	startDrain := func() {
		if drainTimeout <= 0 {
			_ = source.Close()
			return
		}
		drainTimer = time.AfterFunc(drainTimeout, func() {
			drainMu.Lock()
			defer drainMu.Unlock()
			if !drainComplete {
				_ = source.Close()
			}
		})
	}
	for {
		part, err := reader.ReadSlice('\n')
		if !oversized {
			if len(line)+len(part) > maxACPFrameBytes {
				line = nil
				oversized = true
				if bytes.IndexByte(part, '\n') < 0 {
					startDrain()
				}
			} else {
				line = append(line, part...)
			}
		}
		if errors.Is(err, bufio.ErrBufferFull) {
			continue
		}
		if err != nil && !errors.Is(err, io.EOF) {
			stopDrain()
			return nil, oversized, err
		}
		if oversized {
			stopDrain()
			return nil, true, err
		}
		if len(line) > 0 && line[len(line)-1] == '\n' {
			line = line[:len(line)-1]
			if len(line) > 0 && line[len(line)-1] == '\r' {
				line = line[:len(line)-1]
			}
		}
		return line, false, err
	}
}

func loadEventLogFixtureEntries(path string) ([]acp.LogEntry, error) {
	file, err := os.Open(filepath.Clean(path))
	if err != nil {
		return nil, err
	}
	defer file.Close()
	var entries []acp.LogEntry
	scanner := bufio.NewScanner(file)
	scanner.Buffer(make([]byte, 0, 64*1024), 4<<20)
	for scanner.Scan() {
		line := scanner.Bytes()
		if len(line) == 0 {
			continue
		}
		var entry acp.LogEntry
		if err := json.Unmarshal(line, &entry); err != nil {
			return nil, err
		}
		entries = append(entries, entry)
	}
	return entries, scanner.Err()
}

func probeHarnessAgentSessions(ctx context.Context, launch WorkerLaunch) ([]AgentSession, error) {
	target, err := HarnessTarget(launch.Session.Harness)
	if err != nil {
		return nil, err
	}
	harness, err := registry.ByTarget(target)
	if err != nil {
		return nil, err
	}
	launchCtx, err := workerLaunchContext(launch)
	if err != nil {
		return nil, err
	}
	syncService := packSync.NewService()
	if _, _, syncErr := syncService.SyncForLaunchOptions(ctx, launchCtx.ProjectRoot, packSync.SyncOptions{
		Mode:          launchCtx.Mode.Name(),
		Target:        &target,
		WorkspaceRoot: launchCtx.WorkspaceRoot,
	}); syncErr != nil {
		return nil, syncErr
	}
	acpLaunch, err := harness.LaunchACP(launchCtx)
	if err != nil {
		return nil, err
	}
	return listACPAgentSessions(ctx, launch, launchCtx, acpLaunch)
}

func listACPAgentSessions(ctx context.Context, launch WorkerLaunch, launchCtx base.LaunchContext, acpLaunch base.ACPLaunch) ([]AgentSession, error) {
	defer releaseACP(ctx, "", acpLaunch.Release)
	cmd := acpLaunch.Cmd
	if cmd == nil {
		return nil, errors.New("harness ACP launch returned nil command")
	}
	workspace := launchCtx.WorkspaceRoot
	client := acp.NewHarnessClient(workspace, acp.NewEventLog(0), acp.NewBroker(nil, nil, nil, nil))
	process, err := connectACP(ctx, launch, workspace, &acpLaunch, client, os.Stderr)
	if err != nil {
		return nil, err
	}
	if err := process.start(); err != nil {
		return nil, err
	}
	clientConn := process.conn
	cleanup := func() {
		if client.Terminals != nil {
			_ = client.Terminals.Close()
		}
		_ = process.stdin.Close()
		_ = process.rewriter.Close()
		_ = process.agentOutW.Close()
		_ = process.clientInW.Close()
		_ = cmd.Process.Kill()
		_ = cmd.Wait()
		_ = process.agentOutR.Close()
		_ = process.clientInR.Close()
	}
	defer cleanup()
	if err := acpLaunch.Finished(); err != nil {
		return nil, err
	}
	initCtx, cancel := context.WithTimeout(ctx, 45*time.Second)
	defer cancel()
	if _, err := initializeACPClient(initCtx, clientConn, acpLaunch.AuthenticateMethodID, false); err != nil {
		return nil, err
	}
	cwd := workspace
	resp, err := clientConn.ListSessions(initCtx, sdkacp.ListSessionsRequest{Cwd: &cwd})
	if err != nil {
		return nil, err
	}
	out := make([]AgentSession, 0, len(resp.Sessions))
	for _, session := range resp.Sessions {
		title := ""
		if session.Title != nil {
			title = *session.Title
		}
		out = append(out, AgentSession{
			ID:    string(session.SessionId),
			Title: title,
			Cwd:   session.Cwd,
		})
	}
	return out, nil
}

// acpPrompter sends prompts over one ACP connection. An agent with QueuesPrompts answers each
// prompt sent during another's turn separately, so the chat's turn ends with the last answer.
type acpPrompter struct {
	historyFailure func(string) bool
	log            *acp.EventLog
	sessionDir     string
	harness        string

	mu           sync.Mutex
	conn         *sdkacp.ClientSideConnection
	sessID       sdkacp.SessionId
	images       bool
	promptSteers bool          // native mid-turn steering via concurrent session/prompt
	handoff      string        // earlier transcript for an agent taking the chat over, sent once
	sent         []*sentPrompt // prompts the agent has not answered, oldest first
	echoes       []pendingEcho // prompt blocks already logged; matching user_message_chunk echoes are dropped
}

type pendingEcho struct {
	text        string
	imageMime   string
	imageDigest [32]byte
	resourceURI string
}

// sentPrompt is a prompt on its way to the agent. One sent behind another stays a delivered
// queued_prompt until the agent takes it in, which ACP v1 shows only as the answer to the one
// before it (claude-agent-acp hands the turn over when the next prompt's echo arrives).
type sentPrompt struct {
	payload  json.RawMessage
	queueID  string
	inserted bool
}

func configureACPSteering(conv *ConversationSession, prompter *acpPrompter, acpLaunch base.ACPLaunch, setup acpSessionSetup) {
	conv.mu.Lock()
	defer conv.mu.Unlock()
	conv.queuesPrompts = acpLaunch.QueuesPrompts
	switch {
	case acpLaunch.Steers:
		conv.steer = prompter.steer
	case acpLaunch.PromptSteers != nil && acpLaunch.PromptSteers(setup.InitInfo):
		prompter.enablePromptSteering()
		conv.steer = func(ctx context.Context, input acp.PromptInput) (bool, error) {
			return prompter.steerPrompt(ctx, conv, input)
		}
	default:
		return
	}
	if conv.agentCapabilities == nil {
		conv.agentCapabilities = &session.AgentCapabilities{}
	}
	conv.agentCapabilities.Steering = true
}

func (p *acpPrompter) enablePromptSteering() {
	p.mu.Lock()
	p.promptSteers = true
	p.mu.Unlock()
}

func (p *acpPrompter) broker() *acp.Broker {
	return acp.NewBroker(p.prompt, p.cancel, nil, brokerSetConfigOption(&p.mu, &p.conn, &p.sessID, p.log))
}

func (p *acpPrompter) ready(setup acpSessionSetup) {
	p.mu.Lock()
	p.sessID = sdkacp.SessionId(setup.AgentSessionID)
	p.images = setup.AgentCapabilities != nil && setup.AgentCapabilities.PromptCapabilities != nil &&
		setup.AgentCapabilities.PromptCapabilities.Image
	p.mu.Unlock()
}

func (p *acpPrompter) prompt(ctx context.Context, input acp.PromptInput) (result error) {
	log := p.log
	// A store that fails is retried by the log, which tells the chat; it does not stop the prompt.
	defer func() { _ = log.Flush() }()
	p.mu.Lock()
	c, sid, images, earlier := p.conn, p.sessID, p.images, p.handoff
	p.handoff = ""
	p.mu.Unlock()
	defer func() {
		if result != nil && earlier != "" {
			p.mu.Lock()
			p.handoff = earlier
			p.mu.Unlock()
		}
	}()
	if c == nil {
		return errors.New("acp session not ready")
	}
	blocks, loggedInput, err := promptContentBlocks(p.sessionDir, input, images, p.harness == "claude")
	if err != nil {
		return err
	}
	if earlier != "" {
		blocks = append([]sdkacp.ContentBlock{sdkacp.TextBlock(earlier)}, blocks...)
	}
	own := &sentPrompt{payload: PromptLogPayload(loggedInput), queueID: input.QueueID}
	p.mu.Lock()
	own.inserted = len(p.sent) == 0 || own.queueID == ""
	if len(p.sent) == 0 {
		p.echoes = nil
	}
	p.sent = append(p.sent, own)
	if own.inserted {
		if p.promptSteers {
			p.recordEchoLocked(blocks)
		}
		log.Append("prompt", time.Now().UnixMilli(), own.payload)
	} else {
		log.Append("queued_prompt", time.Now().UnixMilli(), delivered(own.payload))
	}
	p.mu.Unlock()
	_ = log.Flush()
	acp.Accepted(ctx)
	response, err := c.Prompt(ctx, sdkacp.PromptRequest{SessionId: sid, Prompt: blocks})
	if p.historyFailure != nil && err == nil {
		jetbrains, _ := response.Meta["jetbrains"].(map[string]any)
		air, _ := jetbrains["air"].(map[string]any)
		if failure := air["sessionFailure"]; failure != nil && p.historyFailure(string(MustRawJSON(failure))) {
			err = errOversizedAgentHistory
		}
	}
	p.answered(own, err, response)
	return err
}

// answered retires own: the next prompt is now taken in, and the last answer ends the turn.
// A prompt answered before it was taken in never reached the agent's conversation.
func (p *acpPrompter) answered(own *sentPrompt, err error, response sdkacp.PromptResponse) {
	log := p.log
	p.mu.Lock()
	defer p.mu.Unlock()
	p.sent = slices.DeleteFunc(p.sent, func(sent *sentPrompt) bool { return sent == own })
	last := len(p.sent) == 0
	now := time.Now().UnixMilli()
	switch {
	case !own.inserted:
		reason := "cancelled"
		if err != nil {
			reason = "failed"
			logFailedTurn(log, p.harness, err, false)
		}
		log.Append("dequeued_prompt", now, MustRawJSON(map[string]string{"queueId": own.queueID, "reason": reason}))
	case err != nil:
		logFailedTurn(log, p.harness, err, last)
	}
	if !last && !p.sent[0].inserted {
		p.sent[0].inserted = true
		log.Append("prompt", now, p.sent[0].payload)
	}
	if last && err == nil {
		log.Append("turn_end", now, MustRawJSON(response))
	}
}

// delivered marks a prompt the agent has but has not taken in yet; viewers show it in the queue.
func delivered(payload json.RawMessage) json.RawMessage {
	var body map[string]any
	_ = json.Unmarshal(payload, &body)
	body["delivered"] = true
	return MustRawJSON(body)
}

func (p *acpPrompter) recordEchoLocked(blocks []sdkacp.ContentBlock) {
	for _, block := range blocks {
		switch {
		case block.Text != nil && block.Text.Text != "":
			p.echoes = append(p.echoes, pendingEcho{text: block.Text.Text})
		case block.Image != nil:
			p.echoes = append(p.echoes, pendingEcho{
				imageMime:   block.Image.MimeType,
				imageDigest: sha256.Sum256([]byte(block.Image.Data)),
			})
		case block.ResourceLink != nil:
			p.echoes = append(p.echoes, pendingEcho{resourceURI: block.ResourceLink.Uri})
		}
	}
}

// suppressUserEcho drops a parent-session user_message_chunk that echoes a prompt already logged
// on this turn (including delayed echoes emitted after mid-turn tool updates).
func (p *acpPrompter) suppressUserEcho(block sdkacp.ContentBlock) bool {
	p.mu.Lock()
	defer p.mu.Unlock()
	if len(p.echoes) == 0 {
		return false
	}
	switch {
	case block.Text != nil:
		text := block.Text.Text
		if text == "" {
			return true
		}
		for i := range p.echoes {
			if p.echoes[i].text != "" && strings.HasPrefix(p.echoes[i].text, text) {
				p.echoes[i].text = p.echoes[i].text[len(text):]
				if p.echoes[i].text == "" {
					p.echoes = slices.Delete(p.echoes, i, i+1)
				}
				return true
			}
		}
	case block.Image != nil:
		digest := sha256.Sum256([]byte(block.Image.Data))
		for i := range p.echoes {
			if p.echoes[i].imageMime == block.Image.MimeType && p.echoes[i].imageDigest == digest {
				p.echoes = slices.Delete(p.echoes, i, i+1)
				return true
			}
		}
	case block.ResourceLink != nil:
		for i := range p.echoes {
			if p.echoes[i].resourceURI == block.ResourceLink.Uri {
				p.echoes = slices.Delete(p.echoes, i, i+1)
				return true
			}
		}
	}
	return false
}

// steerPrompt joins a running turn by sending a second concurrent session/prompt without
// session/cancel, for agents that steer natively on concurrent prompts (Antigravity >= 1.5.0).
// It reports false when no prompt is in flight so the caller starts a normal turn instead.
func (p *acpPrompter) steerPrompt(ctx context.Context, conv *ConversationSession, input acp.PromptInput) (bool, error) {
	p.mu.Lock()
	c, sid, images := p.conn, p.sessID, p.images
	active := len(p.sent) > 0
	p.mu.Unlock()
	if c == nil {
		return false, errors.New("acp session not ready")
	}
	if !active {
		return false, nil
	}
	blocks, loggedInput, err := promptContentBlocks(p.sessionDir, input, images, p.harness == "claude")
	if err != nil {
		return false, err
	}
	conv.beginDeliver()
	payload := promptLogFields(loggedInput)
	payload["steered"] = true
	own := &sentPrompt{payload: MustRawJSON(payload), queueID: input.QueueID, inserted: true}
	p.mu.Lock()
	if p.conn == nil || len(p.sent) == 0 {
		p.mu.Unlock()
		conv.endDeliver()
		return false, nil
	}
	p.sent = append(p.sent, own)
	p.recordEchoLocked(blocks)
	p.log.Append("prompt", time.Now().UnixMilli(), own.payload)
	p.mu.Unlock()
	obs.Go("acp.steer_prompt", func() {
		defer conv.endDeliver()
		promptCtx, event := obs.Start(context.WithoutCancel(ctx), "acp.turn", "steer_prompt")
		defer event.End()
		event.Set("session_id", conv.sessionID)
		response, err := c.Prompt(promptCtx, sdkacp.PromptRequest{SessionId: sid, Prompt: blocks})
		if err != nil {
			event.Fail(errors.New("agent did not complete the steer prompt"))
		}
		conv.writes.RLock()
		defer conv.writes.RUnlock()
		p.answered(own, err, response)
		_ = p.log.Flush()
	})
	return true, nil
}

// steer hands input to the agent's running turn with _session/steering, without session/cancel.
// It reports false when no turn can take it, and the caller sends it as a normal prompt.
func (p *acpPrompter) steer(ctx context.Context, input acp.PromptInput) (bool, error) {
	p.mu.Lock()
	c, sid, images := p.conn, p.sessID, p.images
	p.mu.Unlock()
	if c == nil {
		return false, errors.New("acp session not ready")
	}
	blocks, loggedInput, err := promptContentBlocks(p.sessionDir, input, images, p.harness == "claude")
	if err != nil {
		return false, err
	}
	raw, err := c.CallExtension(ctx, "_session/steering", map[string]any{
		"sessionId": sid, "prompt": blocks, "_meta": map[string]any{"steering": map[string]string{"idleBehavior": "promptRequired"}},
	})
	if err != nil {
		return false, err
	}
	var result struct {
		Outcome string `json:"outcome"`
	}
	if err := json.Unmarshal(raw, &result); err != nil {
		return false, err
	}
	switch result.Outcome {
	case "injected":
		payload := promptLogFields(loggedInput)
		payload["steered"] = true
		p.log.Append("prompt", time.Now().UnixMilli(), MustRawJSON(payload))
		return true, nil
	case "promptRequired":
		return false, nil
	}
	return false, fmt.Errorf("the agent could not take the message in (%s)", CmpOr(result.Outcome, "no outcome"))
}

func (p *acpPrompter) cancel(ctx context.Context) error {
	p.mu.Lock()
	c, sid := p.conn, p.sessID
	p.mu.Unlock()
	if c == nil {
		return nil
	}
	return c.Cancel(ctx, sdkacp.CancelNotification{SessionId: sid})
}

// A successful change records the agent's full option set, which is how the session's cached options follow it.
func brokerSetConfigOption(connMu *sync.Mutex, conn **sdkacp.ClientSideConnection, sessID *sdkacp.SessionId, log *acp.EventLog) func(context.Context, string, string) error {
	return func(ctx context.Context, key, value string) error {
		var configValue any
		if err := json.Unmarshal([]byte(value), &configValue); err != nil {
			return errors.New("invalid config value")
		}
		connMu.Lock()
		c, sid := *conn, *sessID
		connMu.Unlock()
		if c == nil {
			return errors.New("acp session not ready")
		}
		request := sdkacp.SetSessionConfigOptionRequest{}
		switch value := configValue.(type) {
		case string:
			request.ValueId = &sdkacp.SetSessionConfigOptionValueId{
				SessionId: sid,
				ConfigId:  sdkacp.SessionConfigId(key),
				Value:     sdkacp.SessionConfigValueId(value),
			}
		case bool:
			request.Boolean = &sdkacp.SetSessionConfigOptionBoolean{
				Type:      "boolean",
				SessionId: sid,
				ConfigId:  sdkacp.SessionConfigId(key),
				Value:     value,
			}
		default:
			return errors.New("config value must be a string or boolean")
		}
		response, err := c.SetSessionConfigOption(ctx, request)
		var rpc *sdkacp.RequestError
		if key == "mode" && request.ValueId != nil && errors.As(err, &rpc) && rpc.Code == -32601 {
			mode := sdkacp.SessionModeId(request.ValueId.Value)
			_, err = c.SetSessionMode(ctx, sdkacp.SetSessionModeRequest{SessionId: sid, ModeId: mode})
			if err == nil && log != nil {
				log.Append("current_mode_update", time.Now().UnixMilli(), MustRawJSON(map[string]any{
					"sessionUpdate": "current_mode_update", "currentModeId": mode,
				}))
			}
			return err
		}
		if err == nil && log != nil && response.ConfigOptions != nil {
			log.Append("config_option_update", time.Now().UnixMilli(), MustRawJSON(map[string]any{
				"sessionUpdate": "config_option_update", "configOptions": response.ConfigOptions,
			}))
		}
		return err
	}
}

func MustRawJSON(v any) json.RawMessage {
	b, err := json.Marshal(v)
	if err != nil {
		return json.RawMessage("{}")
	}
	return b
}

// authRequired reports an agent refusing work until it is signed in again.
func authRequired(err error) bool {
	var request *sdkacp.RequestError
	if !errors.As(err, &request) {
		return false
	}
	if request.Code == sdkacp.NewAuthRequired(nil).Code {
		return true
	}
	// shortcut: Codex answers a revoked or expired sign-in with a generic -32603; match its code once codex-acp sends auth_required.
	return revokedSignInMessage(err.Error())
}

// NeedsSignIn reports a start or turn failure that means the agent must be signed in again, including
// a worker's last stderr line that is only a fragment of Codex's revoked-token JSON.
func NeedsSignIn(err error) bool {
	if err == nil {
		return false
	}
	msg := err.Error()
	return authRequired(err) || strings.Contains(msg, NotSignedIn) || revokedSignInMessage(msg)
}

func revokedSignInMessage(msg string) bool {
	return strings.Contains(msg, "access token could not be refreshed") || strings.Contains(msg, "refresh token was revoked")
}

// resourceNotFound is ACP's error for a session the agent does not have.
const resourceNotFound = -32002

// lostAgentSession reports a prompt refused because the agent no longer has its session, such as
// claude-agent-acp after its Claude Code process was killed.
func lostAgentSession(err error) bool {
	var request *sdkacp.RequestError
	if !errors.As(err, &request) {
		return false
	}
	return request.Code == resourceNotFound || strings.Contains(request.Message, "process exited unexpectedly")
}

// logFailedTurn explains a prompt the agent refused, such as one that needs a sign-in, and ends
// the turn unless another prompt still runs, so viewers see why instead of a turn that never ends.
func logFailedTurn(log *acp.EventLog, harness string, err error, end bool) {
	now := time.Now().UnixMilli()
	description := err.Error()
	if errors.Is(err, context.Canceled) || strings.Contains(description, "context canceled") || strings.Contains(description, "Request cancelled") {
		description = "The request to the agent was interrupted before it finished. Send the message again."
	}
	notice := map[string]any{"sessionUpdate": "notice", "severity": "error", "title": "The agent could not run this prompt", "description": description}
	if authRequired(err) {
		notice["code"], notice["harness"], notice["methods"] = "auth_required", harness, LoginMethods(harness)
		notice["description"] = base.DisplayName(base.Target(harness)) + " needs you to sign in again."
		if harness == "opencode" {
			notice["description"] = "Sign in again or choose a model you are already signed in to."
		}
	}
	log.Append("notice", now, MustRawJSON(notice))
	if end {
		log.Append("turn_end", now, MustRawJSON(map[string]any{"stopReason": "error"}))
	}
}

// LoginMethods are an agent's ways to sign in, known without asking its CLI.
func LoginMethods(name string) []harness.LoginMethod {
	if agent, ok := AgentEntry(name); ok {
		return agent.Login.Methods
	}
	return nil
}

func AgentEntry(name string) (registry.Entry, bool) {
	index := slices.IndexFunc(Agents, func(entry registry.Entry) bool { return string(entry.Target) == name && entry.Login != nil })
	if index < 0 {
		return registry.Entry{}, false
	}
	return Agents[index], true
}

// Agents are the registry entries the gateway reads, signs in and probes; tests replace them.
var Agents = registry.All()

func snapshotCodeServers(launch base.LaunchContext, sessionDir string, target base.Target) error {
	servers, err := base.StagedCodeServers(launch, target)
	if err != nil || len(servers) == 0 {
		return err
	}
	data, err := json.Marshal(servers)
	if err != nil {
		return err
	}
	return paths.WriteAtomic(filepath.Join(sessionDir, mcp.CodeServersFile), data, 0o600)
}
