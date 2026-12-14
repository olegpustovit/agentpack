package claude

import (
	"encoding/json"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"testing"

	base "github.com/olegpustovit/agentpack/internal/harness"
	"github.com/olegpustovit/agentpack/internal/mcp"
	"github.com/olegpustovit/agentpack/internal/paths"
)

const claudeACPFixture = `
const { readFileSync } = require("node:fs");
const { env, stdout } = process;
if (env.CLAUDE_CODE_EXECUTABLE !== env.AGENTPACK_TEST_CLAUDE_ACP_EXECUTABLE ||
    env.CLAUDE_CODE_DISABLE_WORKFLOWS !== "1") {
  throw new Error("unexpected Claude process environment");
}
const frame = JSON.parse(readFileSync(0, "utf8"));
if (frame.method !== "session/resume") {
  throw new Error("expected session/resume");
}
const { plugins, settings, disallowedTools } = frame.params._meta.claudeCode.options;
if (plugins.length !== 2 || !settings || plugins.some(p => p.type !== "local" || !p.path)) {
  throw new Error("expected staged settings and two local plugins");
}
for (const tool of ["Agent", "Bash", "mcp__plugin_agentpack-bundle_test_server"]) {
  if (!disallowedTools.includes(tool)) throw new Error("missing tool restriction: " + tool);
}
stdout.write(JSON.stringify({ jsonrpc: "2.0", id: 1, result: { sessionId: "fixture" } }));
`

func TestACPBootstrapKeepsPreflightPin(t *testing.T) {
	bootstrap := acpBootstrapPlan(true, func(op uint32, _ ...string) []string {
		if op == opACPBootstrap {
			return []string{"@agentclientprotocol/claude-agent-acp@999.0.0", "false", "false", "true", "CLAUDE_CODE_EXECUTABLE="}
		}
		return nil
	})
	if bootstrap.packageSpec != New().ACPAdapter || !bootstrap.queuesPrompts || !bootstrap.steers ||
		!slices.Contains(bootstrap.environment, "CLAUDE_CODE_DISABLE_WORKFLOWS=1") {
		t.Fatalf("fallback bootstrap = %#v", bootstrap)
	}
}

func TestACPDelegationControls(t *testing.T) {
	for _, tc := range []struct {
		name      string
		ctx       base.LaunchContext
		inherited string
		want      string
	}{
		{name: "replace native delegation", ctx: base.LaunchContext{AgentpackTools: true, ReplaceSubagents: true}, want: "CLAUDE_CODE_DISABLE_WORKFLOWS=1"},
		{name: "keep native delegation", ctx: base.LaunchContext{AgentpackTools: true}},
		{name: "without Agentpack tools"},
		{name: "keep explicit native disable", ctx: base.LaunchContext{AgentpackTools: true}, inherited: "CLAUDE_CODE_DISABLE_WORKFLOWS=1", want: "CLAUDE_CODE_DISABLE_WORKFLOWS=1"},
		{name: "replacement also overrides inherited zero", ctx: base.LaunchContext{AgentpackTools: true, ReplaceSubagents: true}, inherited: "CLAUDE_CODE_DISABLE_WORKFLOWS=0", want: "CLAUDE_CODE_DISABLE_WORKFLOWS=1"},
	} {
		t.Run(tc.name, func(t *testing.T) {
			var env []string
			if tc.inherited != "" {
				env = append(env, tc.inherited)
			}
			cmd := exec.Cmd{Env: acpBootstrapPlan(tc.ctx.ReplaceSubagents, nativePlan).commandEnv(env, "/bin/claude")}
			wantEnv := []string{"CLAUDE_CODE_EXECUTABLE=/bin/claude"}
			if tc.want != "" {
				wantEnv = append(wantEnv, tc.want)
			}
			got := cmd.Environ()
			for _, entry := range wantEnv {
				if !slices.Contains(got, entry) {
					t.Fatalf("Claude environment %v missing %q", got, entry)
				}
			}
			if len(got) != len(wantEnv) && os.Getenv("SYSTEMROOT") == "" {
				t.Fatalf("Claude environment = %v, want %v", got, wantEnv)
			}
			var wantTools []string
			if tc.ctx.ReplaceSubagents {
				wantTools = []string{"Agent", "Task"}
			}
			if got := disallowedSessionTools(tc.ctx, nativePlan); !slices.Equal(got, wantTools) {
				t.Fatalf("disallowed tools = %v, want %v", got, wantTools)
			}
		})
	}
}

func TestRewriteSessionPlugins(t *testing.T) {
	rewrite := rewriteSessionPlugins([]string{"/plugins/agentpack"}, "/plugins/agentpack-bundle/agentpack-settings.json", subagentTools, nativePlan)
	line := []byte(`{"jsonrpc":"2.0","id":1,"method":"session/new","params":{"cwd":"/tmp","_meta":{"claudeCode":{"options":{"disallowedTools":["WebSearch"]}}}}}`)
	out := rewrite(line)
	var envelope struct {
		Params struct {
			Meta map[string]any `json:"_meta"`
		} `json:"params"`
	}
	if err := json.Unmarshal(out, &envelope); err != nil {
		t.Fatal(err)
	}
	claudeCode, _ := envelope.Params.Meta["claudeCode"].(map[string]any)
	options, _ := claudeCode["options"].(map[string]any)
	plugins, _ := options["plugins"].([]any)
	if plugin, _ := plugins[0].(map[string]any); len(plugins) != 1 || plugin["type"] != "local" || plugin["path"] != "/plugins/agentpack" {
		t.Fatalf("plugins=%v", plugins)
	}
	if options["settings"] != "/plugins/agentpack-bundle/agentpack-settings.json" {
		t.Fatalf("settings=%v", options["settings"])
	}
	if got, _ := json.Marshal(options["disallowedTools"]); string(got) != `["WebSearch","Agent","Task"]` {
		t.Fatalf("disallowedTools=%s", got)
	}
	for _, method := range []string{"session/load", "session/resume", "session/fork"} {
		line := []byte(`{"method":"` + method + `","params":{"sessionId":"id","cwd":"/tmp"}}`)
		var resumed struct {
			Params struct {
				Meta map[string]any `json:"_meta"`
			} `json:"params"`
		}
		if err := json.Unmarshal(rewrite(line), &resumed); err != nil {
			t.Fatal(err)
		}
		meta, _ := resumed.Params.Meta["claudeCode"].(map[string]any)
		options, _ := meta["options"].(map[string]any)
		if options["settings"] != "/plugins/agentpack-bundle/agentpack-settings.json" {
			t.Fatalf("%s settings=%v", method, options["settings"])
		}
	}
	if got := rewrite([]byte(`{"method":"session/prompt"}`)); string(got) != `{"method":"session/prompt"}` {
		t.Fatalf("unexpected rewrite: %s", got)
	}
}

func TestRewriteSessionPluginsHidesToolsCodeModeReplaces(t *testing.T) {
	rewrite := rewriteSessionPlugins(nil, "", disallowedSessionTools(base.LaunchContext{CodeMode: true}, nativePlan), nativePlan)
	line := []byte(`{"method":"session/new","params":{"cwd":"/tmp"}}`)
	var envelope struct {
		Params struct {
			Meta map[string]any `json:"_meta"`
		} `json:"params"`
	}
	if err := json.Unmarshal(rewrite(line), &envelope); err != nil {
		t.Fatal(err)
	}
	claudeCode, _ := envelope.Params.Meta["claudeCode"].(map[string]any)
	options, _ := claudeCode["options"].(map[string]any)
	if got, _ := json.Marshal(options["disallowedTools"]); string(got) != `["Bash","PowerShell","Monitor","Read","Write","Edit","MultiEdit","NotebookEdit","Glob","Grep"]` {
		t.Fatalf("disallowedTools=%s", got)
	}
}
func TestClaudeCodeExecutableOverride(t *testing.T) {
	dir := t.TempDir()
	adapterBinary := filepath.Join(dir, "claude-adapter")
	configuredBinary := filepath.Join(dir, "claude-configured")
	for _, path := range []string{adapterBinary, configuredBinary} {
		if err := os.WriteFile(path, []byte(""), 0o755); err != nil {
			t.Fatal(err)
		}
	}
	t.Setenv("CLAUDE_CODE_EXECUTABLE", adapterBinary)
	t.Setenv("CLAUDE_CODE_PATH", configuredBinary)
	if got, err := claudeCodeExecutable(); err != nil || got != adapterBinary {
		t.Fatalf("CLAUDE_CODE_EXECUTABLE: got %q, %v", got, err)
	}
	t.Setenv("CLAUDE_CODE_EXECUTABLE", "")
	if got, err := claudeCodeExecutable(); err != nil || got != configuredBinary {
		t.Fatalf("CLAUDE_CODE_PATH fallback: got %q, %v", got, err)
	}
}

func TestPrepareSessionHidesServersScriptsReach(t *testing.T) {
	t.Setenv("AGENTPACK_STAGING_ROOT", t.TempDir())
	ctx := base.LaunchContext{ProjectRoot: t.TempDir(), CodeMode: true}
	plugins, err := paths.StagingPluginsDirForMode(ctx.ProjectRoot, ctx.Mode.Name())
	if err != nil {
		t.Fatal(err)
	}
	bundle := filepath.Join(plugins, paths.StagedAgentpackBundleName)
	if err := os.MkdirAll(bundle, 0o755); err != nil {
		t.Fatal(err)
	}
	staged := `{"claude":{"my.server":{"command":"x"}},"codex":{"other":{"command":"y"}}}`
	if err := os.WriteFile(filepath.Join(bundle, mcp.CodeServersFile), []byte(staged), 0o644); err != nil {
		t.Fatal(err)
	}
	rewrite, err := prepareSessionPlugins(ctx, nativePlan)
	if err != nil {
		t.Fatal(err)
	}
	var envelope struct {
		Params struct {
			Meta struct {
				ClaudeCode struct {
					Options struct {
						DisallowedTools []string `json:"disallowedTools"`
					} `json:"options"`
				} `json:"claudeCode"`
			} `json:"_meta"`
		} `json:"params"`
	}
	if err := json.Unmarshal(rewrite([]byte(`{"method":"session/new","params":{"cwd":"/tmp"}}`)), &envelope); err != nil {
		t.Fatal(err)
	}
	if got := envelope.Params.Meta.ClaudeCode.Options.DisallowedTools; !slices.Contains(got, "mcp__plugin_agentpack-bundle_my_server") || slices.Contains(got, "mcp__plugin_agentpack-bundle_other") {
		t.Fatalf("disallowedTools=%v", got)
	}
}
