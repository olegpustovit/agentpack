//go:build (linux || darwin || windows) && (amd64 || arm64)

package codex

import (
	"bytes"
	"context"
	"encoding/json"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"reflect"
	"slices"
	"strconv"
	"strings"
	"testing"

	"github.com/pelletier/go-toml/v2"

	base "github.com/olegpustovit/agentpack/internal/harness"
	"github.com/olegpustovit/agentpack/internal/mcp"
	"github.com/olegpustovit/agentpack/internal/native"
	"github.com/olegpustovit/agentpack/internal/paths"
)

func TestNativePlansMatchGo(t *testing.T) {
	path := os.Getenv("AGENTPACK_TEST_CODEX_LIBRARY")
	if path == "" {
		cargo, err := exec.LookPath("cargo")
		if err != nil {
			t.Skip("cargo is unavailable")
		}
		versionCmd := exec.Command(cargo, "--version")
		versionCmd.Dir = "../../../rustlibs"
		version, err := versionCmd.Output()
		var major, minor int
		if n, _ := fmt.Sscanf(string(version), "cargo %d.%d", &major, &minor); err != nil || n != 2 || major < 1 || major == 1 && minor < 99 {
			t.Skipf("Rust workspace requires Cargo 1.99 or newer (got %q, %v)", version, err)
		}
		target := t.TempDir()
		build := exec.Command(cargo, "build", "-p", "ap_harness_codex", "--release", "--locked", "--offline", "--target-dir", target)
		build.Dir = versionCmd.Dir
		if output, err := build.CombinedOutput(); err != nil {
			t.Fatalf("build Codex dylib: %v\n%s", err, output)
		}
		path = filepath.Join(target, "release", native.CargoLibraryFilename("harness_"+string(base.Codex)))
	}
	call, unload := base.LoadNativePlan(base.Codex, path)
	if call == nil {
		t.Fatalf("could not load Codex dylib at %s", path)
	}
	t.Cleanup(unload)
	goOnly := func(uint32, ...string) []string { return nil }
	for _, argv := range [][]string{nil, {"--profile", "local"}, {"exec", "task"}, {"exec", "--yolo"}, {"--dangerously-bypass-approvals-and-sandbox"}} {
		if got, want := call(1, argv...), approvalFlagPosition(argv, goOnly); !slices.Equal(got, []string{want}) {
			t.Fatalf("approval flag %q = %q, want %s", argv, got, want)
		}
	}
	if got := call(2); !slices.Equal(got, []string{"login", "--device-auth"}) {
		t.Fatalf("login = %q", got)
	}
	for _, name := range []string{"serverOverloaded", "rateLimitExceeded", "internalServerError", "httpConnectionFailed", "responseStreamConnectionFailed", "responseStreamDisconnected", "unknown"} {
		if got, want := call(3, name, ""), retryTitle(name, false); !slices.Equal(got, []string{want}) {
			t.Fatalf("retry %s = %q, want %s", name, got, want)
		}
	}
	if got, want := call(3, "responseStreamDisconnected", "capacity"), retryTitle("", true); !slices.Equal(got, []string{want}) {
		t.Fatalf("capacity retry = %q, want %s", got, want)
	}
	for _, input := range [][]string{nil, {"maybe"}, {"true", "nul\x00byte"}, {"true", strings.Repeat("a", 1<<20)}} {
		if call(opTerminal, input...) != nil {
			t.Fatal("terminal planner accepted invalid input")
		}
	}
	for _, fields := range [][]string{
		{"unknown"}, {"true"}, {"false", "incomplete"},
		{"false", "codex", "", "bad", "60", "", "", "", ""},
		{"false", "codex", "", "NaN", "60", "", "", "", ""},
		{"false", "codex", "", "5", "bad", "", "", "", ""},
		{"false", "codex", "", "", "60", "", "", "", ""},
	} {
		if got := call(opLimits, fields...); got != nil {
			t.Fatalf("limits operation accepted invalid fields %q: %q", fields, got)
		}
	}
	if got := call(opLimits, "false", "codex", "plus", "25", "60", "0", "", "", ""); !slices.Equal(got, []string{"plan", "0", "0", "primary", "1h", "25", "75", "3600", "0"}) {
		t.Fatalf("typed limits reply = %q", got)
	}
	for _, input := range [][]string{nil, {"true"}, {"true", "maybe"}, {"false", "true", "false"}} {
		if got := call(opACPBootstrap, input...); got != nil {
			t.Fatalf("ACP bootstrap accepted %q: %q", input, got)
		}
	}
	for flags := range 4 {
		input := []string{strconv.FormatBool(flags&1 != 0), strconv.FormatBool(flags&2 != 0)}
		want := append([]string{codexACPPackage, "false", "true"}, call(opACP, input...)...)
		if len(want) != 9 || !slices.Equal(call(opACPBootstrap, input...), want) {
			t.Fatalf("ACP bootstrap policy differs from operation 6 for %q", input)
		}
	}
	for index, value := range []string{"@agentclientprotocol/codex-acp@other", "maybe"} {
		plan := func(op uint32, args ...string) []string {
			fields := call(op, args...)
			if op == opACPBootstrap {
				fields[index] = value
			}
			return fields
		}
		ctx := base.LaunchContext{CodeMode: true, ReplaceSubagents: true}
		got := acpBootstrapPlan(ctx, plan)
		if got.packageSpec != codexACPPackage || got.queuesPrompts || !got.steers || !slices.Equal(got.policy, call(opACP, "true", "true")) {
			t.Fatalf("invalid ACP bootstrap field %d did not use the legacy policy", index)
		}
	}
	t.Run("staged_agent_toml", func(t *testing.T) {
		for _, description := range []string{"Check work", "Révise l'API", "quote \" and slash \\", "control \x01 and tab\t"} {
			const name, instructions = "review", "Review \"quotes\".\nContinue.\n"
			want, err := toml.Marshal(map[string]any{"name": name, "description": description, "developer_instructions": instructions})
			if err != nil {
				t.Fatal(err)
			}
			if got := call(opRenderAgent, name, description, instructions); !slices.Equal(got, []string{"agent", string(want)}) {
				t.Fatalf("native agent for %q = %q, want %q", description, got, want)
			}
		}
	})
	t.Run("release_facade", func(t *testing.T) {
		t.Setenv("AGENTPACK_IMPL_HARNESS_CODEX", "")
		t.Setenv("AGENTPACK_LIB_HARNESS_CODEX", path)
		plan := base.NativePlanFor(base.Codex)
		checkCodexBoundary(t, func(op uint32, args ...string) []string {
			if op == opACP {
				t.Fatal("ACP bootstrap unexpectedly fell back to operation 6")
			}
			result := plan(op, args...)
			if result == nil {
				t.Fatalf("release library did not implement op %d", op)
			}
			return result
		}, true)
	})
	t.Run("legacy_facade", func(t *testing.T) {
		legacy := func(op uint32, args ...string) []string {
			if op >= opTerminal {
				return nil
			}
			return call(op, args...)
		}
		if path := os.Getenv("AGENTPACK_TEST_CODEX_LEGACY_LIBRARY"); path != "" {
			t.Setenv("AGENTPACK_IMPL_HARNESS_CODEX", "")
			t.Setenv("AGENTPACK_LIB_HARNESS_CODEX", path)
			legacy = base.NativePlanFor(base.Codex)
			if legacy(1) == nil || legacy(opTerminal, "false") != nil {
				t.Fatal("published ABI 1.0 did not load")
			}
		}
		checkCodexBoundary(t, legacy, false)
	})
	t.Run("go_rollback", func(t *testing.T) {
		t.Setenv("AGENTPACK_IMPL_HARNESS_CODEX", "go")
		t.Setenv("AGENTPACK_LIB_HARNESS_CODEX", path)
		plan := base.NativePlanFor(base.Codex)
		if got := plan(1); got != nil {
			t.Fatalf("Go rollback returned %q", got)
		}
		checkCodexBoundary(t, plan, false)
	})
	for _, previous := range []struct {
		name, env          string
		oldOp, newOp       uint32
		oldInput, newInput []string
	}{
		{"abi_1_1_facade", "AGENTPACK_TEST_CODEX_ABI_1_1_LIBRARY", opTerminal, opAuthExit, []string{"false"}, []string{"logout"}},
		{"abi_1_2_facade", "AGENTPACK_TEST_CODEX_ABI_1_2_LIBRARY", opAuthExit, opRolloutRepair, []string{"logout"}, []string{"function_call"}},
		{"abi_1_3_facade", "AGENTPACK_TEST_CODEX_ABI_1_3_LIBRARY", opRolloutRepair, opLimits, []string{"function_call"}, nil},
		{"abi_1_4_facade", "AGENTPACK_TEST_CODEX_ABI_1_4_LIBRARY", opLimits, opACPBootstrap, nil, []string{"true", "true"}},
	} {
		path := os.Getenv(previous.env)
		if path == "" {
			continue
		}
		t.Run(previous.name, func(t *testing.T) {
			t.Setenv("AGENTPACK_IMPL_HARNESS_CODEX", "")
			t.Setenv("AGENTPACK_LIB_HARNESS_CODEX", path)
			call := base.NativePlanFor(base.Codex)
			if call(previous.oldOp, previous.oldInput...) == nil || call(previous.newOp, previous.newInput...) != nil {
				t.Fatal("older ABI did not load or accepted a newer operation")
			}
			checkCodexBoundary(t, call, false)
		})
	}
}

func checkCodexBoundary(t *testing.T, plan planCall, requireNativeLimits bool) {
	t.Helper()
	goOnly := func(uint32, ...string) []string { return nil }
	if got, want := limitsRequest(plan), limitsRequest(goOnly); !slices.Equal(got, want) {
		t.Fatalf("limits request = %q, want %q", got, want)
	}
	for _, response := range []string{
		`null`,
		`{"rateLimits":{"limitId":"unused","primary":{"usedPercent":150}}}`,
		`{"rateLimitsByLimitId":{"z":{"limitName":"利用量","planType":"team","primary":{"usedPercent":62.12345678901234,"windowDurationMins":60,"resetsAt":0}},"a":{"planType":"plus","secondary":{"usedPercent":-5,"windowDurationMins":10080,"resetsAt":1793500000}},"null-bucket":null,"b":{"primary":{"usedPercent":null,"windowDurationMins":null,"resetsAt":null},"other":{"ignored":true}}},"extra":true}`,
		`{"rateLimitsByLimitId":{"empty":{"planType":"free"}},"rateLimits":{"primary":{"usedPercent":100}}}`,
		`{"rateLimitsByLimitId":{},"rateLimits":{"primary":{"usedPercent":-0.0,"windowDurationMins":9223372036854775807,"resetsAt":-1}}}`,
		`{"rateLimitsByLimitId":{"z\u0000x":{"limitName":"利用\u0000量","planType":"team\u0000x","primary":{"usedPercent":5e-324}},"a":{"planType":""}}}`,
		`{"rateLimitsByLimitId":{"a":{"planType":"team"},"z":{"planType":"plus","primary":{"windowDurationMins":0},"secondary":{"windowDurationMins":13}}}}`,
		`{"RATELIMITS":{"PRIMARY":{"USEDPERCENT":5}}}`,
		`{"rateLimits":{"primary":{"usedPercent":7}},"rateLimits":{"secondary":{"usedPercent":9}}}`,
	} {
		want, wantPlan, wantErr := parseLimitWindows([]byte(response), goOnly)
		got, gotPlan, err := parseLimitWindows([]byte(response), plan)
		if err != nil || wantErr != nil || gotPlan != wantPlan || !reflect.DeepEqual(got, want) {
			t.Fatalf("limits projection disagrees for %s: %v, %v", response, err, wantErr)
		}
		if requireNativeLimits {
			var usage rateLimitsResponse
			if err := json.Unmarshal([]byte(response), &usage); err != nil {
				t.Fatal(err)
			}
			if _, _, ok := nativeLimitWindows(usage, plan); !ok {
				t.Fatalf("native limits reply was rejected for %s", response)
			}
		}
	}
	for _, response := range []string{
		`{"rateLimits":{"Primary":7},"rateLimitsByLimitId":{"codex":{"primary":{}}}}`,
		`{"rateLimits":{"primary":{"usedPercent":"bad"}}}`,
	} {
		_, _, want := parseLimitWindows([]byte(response), goOnly)
		_, _, got := parseLimitWindows([]byte(response), plan)
		if got == nil || want == nil || got.Error() != want.Error() {
			t.Fatalf("limits error differs for %s: %v, %v", response, got, want)
		}
	}
	t.Run("usage_probe", func(t *testing.T) {
		checkLimitsProbe(t, func(ctx context.Context, home string) base.LimitSnapshot {
			return readLimitsWithPlan(ctx, home, plan)
		})
	})
	user := t.TempDir()
	t.Setenv("HOME", user)
	t.Setenv("USERPROFILE", user)
	t.Setenv("AGENTPACK_HOME", t.TempDir())
	t.Setenv("AGENTPACK_STAGING_ROOT", t.TempDir())
	t.Setenv("CODEX_CONFIG", `{"model":"fixture","agents.enabled":true,"mcp_servers.tool.enabled":true}`)
	binary, err := os.Executable()
	if err != nil {
		t.Fatal(err)
	}
	t.Setenv("CODEX_PATH", binary)
	ctx := base.LaunchContext{ProjectRoot: t.TempDir(), SessionID: "fixture-state"}
	set, err := generations(ctx.ProjectRoot, ctx.Mode.Name())
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = os.RemoveAll(set.Directory) })
	generation, err := set.Begin()
	if err != nil {
		t.Fatal(err)
	}
	defer generation.Abort()
	home := generation.Root()
	if err := os.WriteFile(filepath.Join(home, "config.toml"), []byte("model = \"fixture\"\n"), 0o600); err != nil {
		t.Fatal(err)
	}
	catalog := []byte(`{"models":[{"slug":"fixture","tool_mode":"old","unrelated":1}],"extra":true}`)
	if err := os.WriteFile(filepath.Join(home, codeModeCatalogFile), catalog, 0o600); err != nil {
		t.Fatal(err)
	}
	if err := generation.Commit(); err != nil {
		t.Fatal(err)
	}
	plugins, err := paths.StagingPluginsDirForMode(ctx.ProjectRoot, ctx.Mode.Name())
	if err != nil {
		t.Fatal(err)
	}
	bundle := filepath.Join(plugins, paths.StagedAgentpackBundleName)
	if err := os.MkdirAll(bundle, 0o700); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(bundle, mcp.CodeServersFile), []byte(`{"codex":{"tool":{"command":"fixture"}}}`), 0o600); err != nil {
		t.Fatal(err)
	}
	for _, args := range [][]string{nil, {"exec", "--", "", "雪"}, {"exec", "--yolo"}, {"-c", "login", "--", "login"}, {"--profile", "test", "login", "--device-auth"}, {"login", "--profile", "test", "status"}, {"--config"}} {
		for _, yolo := range []bool{false, true} {
			ctx.Yolo, ctx.Arguments = yolo, args
			wantArgs, wantLogin, wantEnv := terminalPlan(ctx, goOnly)
			if got, login, env := terminalPlan(ctx, plan); !slices.Equal(got, wantArgs) || login != wantLogin || env != wantEnv {
				t.Fatalf("terminal policy %q yolo=%v gave %q/%v/%q, Go gave %q/%v/%q", args, yolo, got, login, env, wantArgs, wantLogin, wantEnv)
			}
			want, finishGo, err := launchWithPlan(ctx, goOnly)
			if err != nil {
				t.Fatal(err)
			}
			got, finishNative, err := launchWithPlan(ctx, plan)
			if err != nil {
				_ = finishGo()
				t.Fatal(err)
			}
			if !slices.Equal(got.Args, want.Args) || (!wantLogin && !slices.Equal(got.Env, want.Env)) {
				t.Errorf("terminal command differs for %q yolo=%v", args, yolo)
			}
			if wantLogin {
				for _, cmd := range []*exec.Cmd{want, got} {
					loginHome := strings.TrimPrefix(cmd.Env[len(cmd.Env)-1], "CODEX_HOME=")
					if loginHome == home || !strings.HasPrefix(filepath.Base(loginHome), ".codex-login-") {
						t.Errorf("expected isolated terminal login home, got %q", loginHome)
					}
				}
			}
			if e1, e2 := finishGo(), finishNative(); e1 != nil || e2 != nil {
				t.Fatalf("finish terminal: %v / %v", e1, e2)
			}
		}
	}
	wantLogin, err := loginWithPlan(goOnly)
	if err != nil {
		t.Fatal(err)
	}
	defer wantLogin.Cleanup()
	gotLogin, err := loginWithPlan(plan)
	if err != nil {
		t.Fatal(err)
	}
	defer gotLogin.Cleanup()
	if !slices.Equal(gotLogin.Command.Args, wantLogin.Command.Args) || gotLogin.Code.String() != wantLogin.Code.String() || gotLogin.Finish() == nil {
		t.Fatal("device login flow differs")
	}
	config := func(flow base.LoginFlow) []byte {
		t.Helper()
		env := flow.Command.Env
		home, found := strings.CutPrefix(env[len(env)-1], "CODEX_HOME=")
		if !found {
			t.Fatal("missing isolated device login environment")
		}
		data, err := os.ReadFile(filepath.Join(home, "config.toml"))
		if err != nil {
			t.Fatal(err)
		}
		return data
	}
	if !bytes.Equal(config(gotLogin), config(wantLogin)) {
		t.Fatal("device login config differs")
	}
	adapter := filepath.Join(t.TempDir(), "codex-acp.cjs")
	fixture := `const fs = require('node:fs');
const path = require('node:path');
const config = JSON.parse(process.env.CODEX_CONFIG);
const home = process.env.CODEX_HOME;
fs.accessSync(path.join(home, 'config.toml'));
fs.accessSync(config.model_catalog_json);
if (config.model !== 'fixture' || config['agents.enabled'] !== false ||
    config['mcp_servers.tool.enabled'] !== false) process.exit(1);
console.log(` + strconv.Quote(capacityRetryLine) + `);
`
	if err := os.WriteFile(adapter, []byte(fixture), 0o600); err != nil {
		t.Fatal(err)
	}
	resolve := func(_ context.Context, spec string) (string, error) {
		if spec != codexACPPackage {
			t.Fatalf("unexpected adapter pin %q", spec)
		}
		return adapter, nil
	}
	for flags := range 4 {
		ctx.Arguments = nil
		ctx.ReplaceSubagents, ctx.CodeMode = flags&1 != 0, flags&2 != 0
		want, err := acpLaunchWithPlan(ctx, resolve, goOnly)
		if err != nil {
			t.Fatal(err)
		}
		got, err := acpLaunchWithPlan(ctx, resolve, plan)
		if err != nil {
			_ = want.Release()
			t.Fatal(err)
		}
		if !slices.Equal(got.Cmd.Args, want.Cmd.Args) || !slices.Equal(got.Cmd.Env, want.Cmd.Env) || got.QueuesPrompts || !got.Steers || got.RepairSession == nil || got.HistoryFailure == nil {
			t.Errorf("ACP launch differs for flags %d", flags)
		}
		if ctx.CodeMode && ctx.ReplaceSubagents {
			t.Run("acp_stdio", func(t *testing.T) {
				if _, err := exec.LookPath("node"); err != nil {
					t.Skip("node is unavailable")
				}
				line, err := got.Cmd.Output()
				if err != nil || strings.TrimSpace(string(line)) != capacityRetryLine {
					t.Fatalf("Codex adapter fixture did not produce the retry frame: %v", err)
				}
				if result := got.AdaptAgent(bytes.TrimSpace(line)); len(result.Log) != 1 || result.Later == nil {
					t.Fatal("Codex adapter retry frame did not reach the host")
				}
			})
		}
		for _, line := range []string{capacityRetryLine, strings.ReplaceAll(capacityRetryLine, "1/5", "1/x 2/5"), strings.ReplaceAll(capacityRetryLine, "1/5", "１/５"), strings.ReplaceAll(capacityRetryLine, "1/5", "999999999999999999999/2"), strings.ReplaceAll(capacityRetryLine, "1/5", "no retry count"), strings.Replace(capacityRetryLine, "session/update", "unknown", 1), `{"method":`} {
			native, fallback := got.AdaptAgent([]byte(line)), want.AdaptAgent([]byte(line))
			if len(native.Log) != len(fallback.Log) || (native.Later == nil) != (fallback.Later == nil) {
				t.Errorf("ACP retry behavior differs for %s", line)
			} else if len(native.Log) != 0 && !bytes.Equal(native.Log[0].Payload, fallback.Log[0].Payload) {
				t.Errorf("ACP retry payload %s, Go payload %s", native.Log[0].Payload, fallback.Log[0].Payload)
			}
		}
		if e1, e2 := want.Release(), got.Release(); e1 != nil || e2 != nil {
			t.Fatalf("finish ACP: %v / %v", e1, e2)
		}
	}
	wantCatalog, wantErr := withoutNativeTools(catalog, goOnly)
	gotCatalog, err := withoutNativeTools(catalog, plan)
	if err != nil || wantErr != nil || !bytes.Equal(wantCatalog, gotCatalog) {
		t.Fatalf("catalog differs: %v / %v", err, wantErr)
	}
	if got := plan(opLogin, "status"); got != nil && !slices.Equal(got, []string{"login", "status"}) {
		t.Fatalf("account probe argv = %q", got)
	}
	hasAuthExit := len(plan(opAuthExit, "logout")) == 1
	for _, test := range []struct {
		args   []string
		logout bool
	}{
		{[]string{"mcp", "logout", "example"}, false},
		{[]string{"--remote", "logout", "login", "status"}, false},
		{[]string{"-c", "model=fixture", "logout"}, true},
		{[]string{"--", "mcp", "logout"}, true},
		{nil, true},
	} {
		if got, want := missingAuthMeansLogout(test.args, plan), test.logout && hasAuthExit; got != want {
			t.Fatalf("missing staged auth after %q: logout=%t, want %t", test.args, got, want)
		}
		if missingAuthMeansLogout(test.args, goOnly) {
			t.Fatalf("logout without a native decision for %q", test.args)
		}
	}
	for _, command := range []string{"exec", "logout"} {
		t.Run("missing_auth_"+command, func(t *testing.T) {
			user := t.TempDir()
			t.Setenv("HOME", user)
			t.Setenv("USERPROFILE", user)
			t.Setenv("AGENTPACK_HOME", t.TempDir())
			nativeAuth := filepath.Join(user, ".codex", "auth.json")
			if err := os.MkdirAll(filepath.Dir(nativeAuth), 0o700); err != nil {
				t.Fatal(err)
			}
			if err := os.WriteFile(nativeAuth, []byte(`{"OPENAI_API_KEY":"fixture"}`), 0o600); err != nil {
				t.Fatal(err)
			}
			staged := t.TempDir()
			if err := os.WriteFile(filepath.Join(staged, "config.toml"), nil, 0o600); err != nil {
				t.Fatal(err)
			}
			if err := finishAuthLaunch(staged, []string{command}, plan); err != nil {
				t.Fatal(err)
			}
			_, err := os.Stat(nativeAuth)
			if command == "logout" && hasAuthExit {
				if !os.IsNotExist(err) {
					t.Fatalf("logout left native credentials: %v", err)
				}
			} else if err != nil {
				t.Fatalf("%s removed native credentials: %v", command, err)
			} else if err := verifyAuth(staged); err != nil {
				t.Fatal(err)
			}
		})
	}
	oversized := strings.Repeat("x", codexToolInputLimit+1)
	atLimit := strings.Repeat("é", codexToolInputLimit)
	for _, test := range []struct {
		line  string
		count int
	}{
		{`{"type":"response_item","payload":{"type":"function_call","arguments":"` + oversized + `"}}`, 1},
		{`{"type":"compacted","payload":{"replacement_history":[{"type":"custom_tool_call","input":"` + oversized + `"},{"type":"function_call_output","output":"` + oversized + `"}]}}`, 1},
		{`{"type":"response_item","payload":{"type":"custom_tool_call","input":"` + atLimit + `"}}`, 0},
	} {
		before, after := []byte(test.line), []byte(test.line)
		fallback, native := repairRolloutLine(before, goOnly), repairRolloutLine(after, plan)
		if fallback != test.count || native != test.count || !bytes.Equal(before, after) || len(after) != len(test.line) {
			t.Fatalf("rollout recovery differs at %d bytes: got %d replacements, Go %d, want %d", len(test.line), native, fallback, test.count)
		}
	}
}
