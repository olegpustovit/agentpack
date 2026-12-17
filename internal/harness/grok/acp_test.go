package grok

import (
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"

	base "github.com/olegpustovit/agentpack/internal/harness"
	"github.com/olegpustovit/agentpack/internal/mode"
	"github.com/olegpustovit/agentpack/internal/paths"
)

func TestMain(m *testing.M) {
	if os.Getenv("AGENTPACK_TEST_GROK_STDIO_CHILD") == "1" {
		os.Exit(grokStdioChild())
	}
	os.Exit(paths.RunIsolated(m))
}

func grokStdioChild() int {
	credentials, err := os.ReadFile(filepath.Join(os.Getenv("GROK_HOME"), "auth.json"))
	if err != nil || string(credentials) != `{"token":"fixture"}` {
		return 2
	}
	var request struct {
		Method string
		Params struct {
			Meta map[string]json.RawMessage `json:"_meta"`
		}
	}
	if err := json.NewDecoder(os.Stdin).Decode(&request); err != nil || request.Method != "session/new" {
		return 3
	}
	_, profile := request.Params.Meta["agentProfile"]
	if profile != (os.Getenv("AGENTPACK_TEST_GROK_CODE_MODE") == "1") {
		return 4
	}
	fmt.Println(`{"jsonrpc":"2.0","method":"_x.ai/authenticate","params":{"methodId":"grok.com"}}`)
	fmt.Println(`{"jsonrpc":"2.0","method":"x.ai/session/update","params":{"sessionId":"fixture","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"fixture"}}}}`)
	fmt.Println(`{"jsonrpc":"2.0","method":"_x.ai/billing","params":{}}`)
	return 0
}

func TestAdaptAgentLine(t *testing.T) {
	tests := []struct {
		name       string
		line       string
		wantMethod string
		pass       bool
	}{
		{
			name:       "xai session update",
			line:       `{"jsonrpc":"2.0","method":"x.ai/session/update","params":{"sessionId":"s1","update":{"toolCall":{"toolCallId":"t1"}}}}`,
			wantMethod: "session/update",
		},
		{
			name:       "underscore prefix",
			line:       `{"jsonrpc":"2.0","method":"_x.ai/session/update","params":{"sessionId":"s1","update":{"agentMessageChunk":{"content":{"type":"text","text":{"text":"hi"}}}}}}`,
			wantMethod: "session/update",
		},
		{
			name: "authenticate passthrough",
			line: `{"jsonrpc":"2.0","method":"_x.ai/authenticate","params":{"methodId":"grok.com"}}`,
			pass: true,
		},
		{
			name: "billing dropped",
			line: `{"jsonrpc":"2.0","method":"_x.ai/billing","params":{}}`,
			pass: false,
		},
	}
	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			in := []byte(tt.line)
			got := adaptAgentFrame(in, nativePlan)
			if tt.pass {
				if got.Forward != nil {
					t.Fatalf("forward=%q", got.Forward)
				}
				return
			}
			if tt.wantMethod == "" {
				if got.Forward == nil || len(got.Forward) != 0 {
					t.Fatalf("forward=%q", got.Forward)
				}
				return
			}
			if len(got.Forward) == 0 {
				t.Fatal("expected rewritten line")
			}
			var out struct {
				Method string `json:"method"`
			}
			if err := json.Unmarshal(got.Forward, &out); err != nil {
				t.Fatal(err)
			}
			if out.Method != tt.wantMethod {
				t.Fatalf("method=%q", out.Method)
			}
		})
	}
}

func TestACPLaunchRequiresStoredCredentials(t *testing.T) {
	home := t.TempDir()
	agentpackHome := t.TempDir()
	t.Setenv("HOME", home)
	t.Setenv("AGENTPACK_HOME", agentpackHome)
	executable, err := os.Executable()
	if err != nil {
		t.Fatal(err)
	}
	t.Setenv("GROK_PATH", executable)
	native := filepath.Join(home, ".grok")
	if err := os.MkdirAll(native, 0o700); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(native, "auth.json"), []byte(`{"token":"stale"}`), 0o600); err != nil {
		t.Fatal(err)
	}
	shared, err := sharedCredentialsDir()
	if err != nil {
		t.Fatal(err)
	}
	if err := os.MkdirAll(shared, 0o700); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(shared, "auth.json.initialized"), nil, 0o600); err != nil {
		t.Fatal(err)
	}
	project := t.TempDir()
	_, err = acpLaunch(base.LaunchContext{
		ProjectRoot: project, WorkspaceRoot: project, Mode: mode.ImplicitEffective(),
	})
	if err == nil || !strings.Contains(err.Error(), "stored login") {
		t.Fatalf("acpLaunch error = %v", err)
	}
}

func TestACPLaunchAuthenticatesWithExistingCredentials(t *testing.T) {
	checkACPStdio(t, acpLaunch, false)
}

func checkACPStdio(t *testing.T, run func(base.LaunchContext) (base.ACPLaunch, error), codeMode bool) {
	t.Helper()
	home := t.TempDir()
	t.Setenv("HOME", home)
	t.Setenv("USERPROFILE", home)
	t.Setenv("AGENTPACK_HOME", t.TempDir())
	t.Setenv("AGENTPACK_STAGING_ROOT", t.TempDir())
	executable, err := os.Executable()
	if err != nil {
		t.Fatal(err)
	}
	t.Setenv("GROK_PATH", executable)
	project := t.TempDir()
	mode := mode.ImplicitEffective()
	shared, err := sharedCredentialsDir()
	if err != nil {
		t.Fatal(err)
	}
	if err := os.MkdirAll(shared, 0o700); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(shared, "auth.json"), []byte(`{"token":"fixture"}`), 0o600); err != nil {
		t.Fatal(err)
	}
	workspace := filepath.Join(project, "checkout space 雪")
	launch, err := run(base.LaunchContext{
		ProjectRoot: project, WorkspaceRoot: workspace, Mode: mode, CodeMode: codeMode, Yolo: codeMode,
		Arguments: []string{"unused-terminal-argument"},
	})
	if err != nil {
		t.Fatal(err)
	}
	if launch.AuthenticateMethodID != "grok.com" {
		t.Fatalf("AuthenticateMethodID = %q", launch.AuthenticateMethodID)
	}
	staged, err := StagingHome(project, mode.Name())
	if err != nil {
		t.Fatal(err)
	}
	if info, err := os.Stat(filepath.Join(staged, "auth.json")); err != nil || !info.Mode().IsRegular() {
		t.Fatalf("staged Grok credentials: info=%v err=%v", info, err)
	}
	wantArgs := []string{"--cwd", workspace, "agent", "stdio"}
	if codeMode {
		wantArgs = append([]string{"--always-approve"}, wantArgs...)
	}
	if !slices.Equal(launch.Cmd.Args[1:], wantArgs) {
		t.Fatalf("ACP argv = %q, want %q", launch.Cmd.Args[1:], wantArgs)
	}
	request := []byte(`{"jsonrpc":"2.0","id":2,"method":"session/new","params":{"_meta":{"modelId":"fixture"}}}`)
	launch.Cmd.Env = append(launch.Cmd.Env, "AGENTPACK_TEST_GROK_STDIO_CHILD=1", "AGENTPACK_TEST_GROK_CODE_MODE=0")
	if codeMode {
		if launch.Rewrite == nil || launch.Refuse == nil ||
			!launch.Refuse("other", map[string]any{"tool_name": "other__fixture"}) ||
			launch.Refuse("other", map[string]any{"tool_name": "agentpack__fixture"}) {
			t.Fatal("Code Mode callbacks did not apply Grok's tool policy")
		}
		request = launch.Rewrite(request)
		launch.Cmd.Env = append(launch.Cmd.Env, "AGENTPACK_TEST_GROK_CODE_MODE=1")
	} else if launch.Rewrite != nil || launch.Refuse != nil {
		t.Fatal("plain ACP launch installed Code Mode callbacks")
	}
	launch.Cmd.Stdin = strings.NewReader(string(request) + "\n")
	output, err := launch.Cmd.Output()
	if err != nil {
		t.Fatalf("run Grok stdio fixture: %v", err)
	}
	lines := strings.Split(strings.TrimSpace(string(output)), "\n")
	if len(lines) != 3 {
		t.Fatalf("fixture output = %q", output)
	}
	if got := launch.AdaptAgent([]byte(lines[0])).Forward; got != nil {
		t.Fatalf("authentication frame changed: %q", got)
	}
	update := launch.AdaptAgent([]byte(lines[1])).Forward
	if text, ok := base.AgentMessageText(update); !ok || text != "fixture" {
		t.Fatalf("agent update = %q", update)
	}
	if got := launch.AdaptAgent([]byte(lines[2])).Forward; got == nil || len(got) != 0 {
		t.Fatalf("private frame = %q", got)
	}
	if err := launch.Finished(); err != nil {
		t.Fatal(err)
	}
}

func TestCodeModeProfileJoinsSessionRequests(t *testing.T) {
	out := rewriteClientFrame([]byte(`{"jsonrpc":"2.0","id":2,"method":"session/new","params":{"cwd":"/w","_meta":{"modelId":"m"}}}`), nativePlan)
	var envelope struct {
		Params struct {
			Meta map[string]json.RawMessage `json:"_meta"`
		} `json:"params"`
	}
	if err := json.Unmarshal(out, &envelope); err != nil || string(envelope.Params.Meta["modelId"]) != `"m"` ||
		!strings.Contains(string(envelope.Params.Meta["agentProfile"]), `"disallowedTools":["bash"`) {
		t.Fatalf("rewritten %s: %v", out, err)
	}
	prompt := []byte(`{"method":"session/prompt","params":{}}`)
	if got := rewriteClientFrame(prompt, nativePlan); string(got) != string(prompt) {
		t.Fatalf("prompt rewritten: %s", got)
	}
}

func TestRefuseOtherMCPKeepsAgentpack(t *testing.T) {
	for name, refused := range map[string]bool{"probe__secret_word": true, "agentpack__execute": false, "": false} {
		if got := refuseOtherMCP(map[string]any{"tool_name": name, "variant": "UseTool"}, nativePlan); got != refused {
			t.Fatalf("%q refused = %v", name, got)
		}
	}
}
