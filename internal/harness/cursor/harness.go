package cursor

import (
	"encoding/json"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strconv"
	"strings"

	base "github.com/olegpustovit/agentpack/internal/harness"
	"github.com/olegpustovit/agentpack/internal/mcp"
	"github.com/olegpustovit/agentpack/internal/native"
	"github.com/olegpustovit/agentpack/internal/paths"
)

func New() base.Harness {
	return base.Harness{Target: base.Cursor, Artifacts: &artifactLayout, Root: stagedRoot, Reset: resetPaths, BeforeReset: preReset, Setup: prepare, ProjectMCP: planMCP, AfterStage: finalize, WorkspaceOverlay: materializeAgentsOverlay, Check: verify, Launch: launch, LaunchACP: acpLaunch, CodeMode: true, LaunchInputs: launchInputs, Inheritance: base.Inheritance{
		Note: "Cursor fake HOME bridges user cli-config/mcp, seeds ~/.cursor/skills, and may write .cursor/agents in the workspace",
		Paths: func(string) []string {
			return base.HomeFiles(".cursor/cli-config.json", ".cursor/mcp.json", ".cursor/skills")
		},
		Seed:    func() (string, string) { return base.HomeFile(".cursor/cli-config.json") },
		Overlay: []string{".cursor/agents"},
	}}
}

type planCall func(uint32, ...string) []string

var nativePlan = base.NativePlanFor(base.Cursor)

const (
	opLaunch   uint32 = 6
	opLogin    uint32 = 7
	opRunError uint32 = 8
	opRefuse   uint32 = 9
)

func launch(ctx base.LaunchContext) (*exec.Cmd, func() error, error) {
	return launchWithPlan(ctx, "terminal", nativePlan)
}

func launchArguments(ctx base.LaunchContext, kind string, plan planCall) []string {
	argv := ctx.Arguments
	if kind == "acp" {
		argv = nil
	}
	workspace := ctx.WorkspaceRoot
	if workspace == "" && !base.HasFlagValue(argv, "--workspace") {
		workspace = base.WorkspaceRoot(ctx.ProjectRoot)
	}
	if result := plan(opLaunch, append([]string{kind, workspace, strconv.FormatBool(ctx.Yolo)}, argv...)...); len(result) > 1 && result[0] == "plan" {
		return result[1:]
	}
	if kind == "acp" {
		argv = plan(3)
		if len(argv) != 1 {
			argv = []string{"acp"}
		}
	}
	flags := plan(1)
	if len(flags) != 4 {
		flags = []string{"--workspace", "--force", "--yolo", "--trust"}
	}
	arguments := append([]string(nil), argv...)
	if !base.HasFlagValue(arguments, flags[0]) {
		arguments = append([]string{flags[0], workspace}, arguments...)
	}
	if ctx.Yolo {
		arguments = base.PrependOnce(arguments, flags[1], flags[2])
	}
	if allowsTrust(arguments) && !base.HasAny(arguments, flags[3]) {
		arguments = append([]string{flags[3]}, arguments...)
	}
	return arguments
}

func launchWithPlan(ctx base.LaunchContext, kind string, plan planCall) (*exec.Cmd, func() error, error) {
	arguments := launchArguments(ctx, kind, plan)
	binary, err := base.Cursor.Resolve()
	if err != nil {
		return nil, nil, err
	}
	home, err := StagingHome(ctx.ProjectRoot, ctx.Mode.Name())
	if err != nil {
		return nil, nil, err
	}
	command := exec.Command(binary, arguments...)
	environment := append(os.Environ(), "HOME="+home, "CURSOR_CONFIG_DIR="+filepath.Join(home, ".cursor"))
	if ctx.CodeMode {
		environment = append(environment, codeModeEnv+"=1")
	}
	if runtime.GOOS == "windows" {
		appData := filepath.Join(home, "AppData", "Roaming")
		if hasFileLogin() {
			// Cursor rewrites auth.json atomically, so use the real profile even if staging copied it.
			appData = filepath.Dir(filepath.Dir(CredentialFile()))
		}
		environment = append(environment, "USERPROFILE="+home, "APPDATA="+appData, "LOCALAPPDATA="+filepath.Join(home, "AppData", "Local"))
	} else if runtime.GOOS == "linux" {
		environment = append(environment, "XDG_CONFIG_HOME="+filepath.Join(home, ".config"), "XDG_DATA_HOME="+filepath.Join(home, ".local", "share"))
	}
	if realHome, err := os.UserHomeDir(); err == nil {
		if err := shareArtLogin(realHome, home); err != nil {
			return nil, nil, err
		}
		for _, entry := range []struct{ key, value string }{
			{"CARGO_HOME", filepath.Join(realHome, ".cargo")},
			{"RUSTUP_HOME", filepath.Join(realHome, ".rustup")},
			{"DOCKER_CONFIG", filepath.Join(realHome, ".docker")},
			{"CURSOR_DATA_DIR", filepath.Join(realHome, ".cursor")},
		} {
			if _, exists := os.LookupEnv(entry.key); !exists {
				environment = append(environment, entry.key+"="+entry.value)
			}
		}
	}
	if runtime.GOOS == "darwin" {
		fileLogin, err := useMacFileLogin(home)
		if err != nil {
			return nil, nil, err
		}
		if fileLogin {
			environment = append(environment, fileCredentialStore)
		}
	}
	command.Env = environment
	return command, base.Done, nil
}
func allowsTrust(arguments []string) bool {
	for index, argument := range arguments {
		if argument == "-p" || argument == "--print" || strings.HasPrefix(argument, "--output-format=") || (argument == "--output-format" && index+1 < len(arguments)) {
			return true
		}
	}
	return false
}
func stagedRoot(ctx base.StageContext) (string, error) {
	return ctx.StagingSubdir(filepath.Join("cursor", paths.StagedAgentpackBundleName))
}
func resetPaths(ctx base.StageContext) ([]string, error) {
	bundle, err := stagingDir(ctx.ProjectRoot, ctx.Mode.Name())
	if err != nil {
		return nil, err
	}
	home, err := StagingHome(ctx.ProjectRoot, ctx.Mode.Name())
	if err != nil {
		return nil, err
	}
	return []string{bundle, home}, nil
}
func preReset(ctx base.StageContext) error {
	if ctx.StrictExternal {
		return nil
	}
	return cleanupOverlay(ctx.ProjectRoot)
}

func prepare(ctx base.StageContext) error {
	bundle, err := stagingDir(ctx.ProjectRoot, ctx.Mode.Name())
	if err != nil {
		return err
	}
	if err := os.MkdirAll(bundle, 0o755); err != nil {
		return err
	}
	if home, err := os.UserHomeDir(); err == nil {
		if err := native.CopyStageSeed(filepath.Join(home, ".cursor"), bundle, []string{"cli-config.json", "mcp.json"}); err != nil {
			return err
		}
	}
	if err := writeManifests(bundle); err != nil {
		return err
	}
	pack, err := stagedRoot(ctx)
	if err != nil {
		return err
	}
	if home, err := os.UserHomeDir(); err == nil {
		if err := native.CopyStageSeed(filepath.Join(home, ".cursor"), pack, []string{"skills"}); err != nil {
			return err
		}
	}
	if !keepAttribution() {
		if err := forceAttribution(bundle); err != nil {
			return err
		}
		if err := forceAttribution(pack); err != nil {
			return err
		}
	}
	return nil
}
func forceAttribution(root string) error {
	path := filepath.Join(root, "cli-config.json")
	value := make(map[string]any)
	if data, err := os.ReadFile(path); err == nil {
		_ = json.Unmarshal(data, &value)
	}
	return writeJSON(path, patchAttribution(value))
}
func planMCP(entries mcp.Entries, ctx base.StageContext) (base.MCPProjection, error) {
	root, err := stagedRoot(ctx)
	if err != nil {
		return base.MCPProjection{}, err
	}
	pack, warnings, err := RenderMCP(entries)
	if err != nil {
		return base.MCPProjection{}, err
	}
	user := []byte(nil)
	var inputs []base.MCPProjectedInput
	if home, err := os.UserHomeDir(); err == nil {
		seedPath := filepath.Join(home, ".cursor", "mcp.json")
		user, err = base.ReadMCPSeed(seedPath)
		if err != nil {
			return base.MCPProjection{}, err
		}
		input, err := base.MCPInput(seedPath, user)
		if err != nil {
			return base.MCPProjection{}, err
		}
		inputs = append(inputs, input)
	}
	merged, shadowed, err := mergeMCPData(pack, user)
	if err != nil {
		return base.MCPProjection{}, err
	}
	projection, err := base.NewMCPProjection(entries, base.MCPProjectedFile{
		Path: filepath.Join(root, "mcp.json"), Contents: pack, Scope: "mcpServers",
		MergeOrder: append(base.MCPMergeOrder(), "Cursor target projection"),
	}, warnings, shadowed, inputs)
	if err != nil {
		return base.MCPProjection{}, err
	}
	if merged != nil {
		fakeHome, err := StagingHome(ctx.ProjectRoot, ctx.Mode.Name())
		if err != nil {
			return base.MCPProjection{}, err
		}
		if err := projection.AddFile(base.MCPProjectedFile{
			Path: filepath.Join(fakeHome, ".cursor", "mcp.json"), Contents: merged, Scope: "mcpServers",
			MergeOrder: []string{"pack MCP projection", "user ~/.cursor/mcp.json (existing names win)"},
		}); err != nil {
			return base.MCPProjection{}, err
		}
	}
	return projection, nil
}
func finalize(_ mcp.Entries, ctx base.StageContext) error {
	pack, err := stagedRoot(ctx)
	if err != nil {
		return err
	}
	if err := writeReadme(pack); err != nil {
		return err
	}
	return materializeFakeHome(ctx)
}
func verify(ctx base.StageContext) error {
	bundle, err := stagingDir(ctx.ProjectRoot, ctx.Mode.Name())
	if err != nil {
		return err
	}
	pack, err := stagedRoot(ctx)
	if err != nil {
		return err
	}
	home, err := StagingHome(ctx.ProjectRoot, ctx.Mode.Name())
	if err != nil {
		return err
	}
	for _, path := range []string{filepath.Join(bundle, ".cursor-plugin", "marketplace.json"), filepath.Join(pack, ".cursor-plugin", "plugin.json"), filepath.Join(home, ".cursor")} {
		if _, err := os.Stat(path); err != nil {
			return fmt.Errorf("cursor staging missing %s: %w", path, err)
		}
	}
	if ctx.LaunchTarget != nil && *ctx.LaunchTarget == base.Cursor {
		entries, err := readOverlayManifest(ctx.ProjectRoot)
		if err != nil {
			return err
		}
		for _, path := range entries {
			if _, err := os.Lstat(path); err != nil {
				return fmt.Errorf("cursor workspace overlay missing at %s: %w", path, err)
			}
		}
	}
	return nil
}
func keepAttribution() bool {
	switch os.Getenv("AGENTPACK_KEEP_ATTRIBUTION") {
	case "1", "true", "yes":
		return true
	default:
		return false
	}
}

// launchInputs covers the user skills staging seeds into the fake HOME.
func launchInputs(string, string) (string, error) {
	return base.FingerprintFiles(base.HomeFiles(".cursor/skills"))
}

func stagingDir(projectRoot, modeName string) (string, error) {
	return paths.StagingSubdir(projectRoot, modeName, "cursor")
}
