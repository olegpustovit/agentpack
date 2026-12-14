package claude

import (
	"bytes"
	"context"
	"os"
	"path/filepath"
	"testing"

	base "github.com/olegpustovit/agentpack/internal/harness"
)

func BenchmarkACPAdapterSetup(b *testing.B) {
	home := b.TempDir()
	b.Setenv("HOME", home)
	b.Setenv("USERPROFILE", home)
	b.Setenv("CLAUDE_CONFIG_DIR", "")
	b.Setenv("AGENTPACK_HOME", b.TempDir())
	binary, err := os.Executable()
	if err != nil {
		b.Fatal(err)
	}
	b.Setenv("CLAUDE_CODE_EXECUTABLE", binary)
	adapter := filepath.Join(b.TempDir(), "claude-acp.cjs")
	if err := os.WriteFile(adapter, nil, 0o600); err != nil {
		b.Fatal(err)
	}
	resolve := func(context.Context, string) (string, error) { return adapter, nil }
	frame := []byte(`{"jsonrpc":"2.0","id":1,"method":"session/resume","params":{"sessionId":"fixture","cwd":"/test"}}`)
	for _, name := range []string{"cold", "warm"} {
		b.Run(name, func(b *testing.B) {
			staging := filepath.Join(b.TempDir(), "staging")
			b.Setenv("AGENTPACK_STAGING_ROOT", staging)
			ctx := base.LaunchContext{ProjectRoot: b.TempDir(), CodeMode: true, ReplaceSubagents: true}
			stage := base.StageContext{ProjectRoot: ctx.ProjectRoot, Mode: ctx.Mode}
			if err := prepare(stage); err != nil {
				b.Fatal(err)
			}
			if _, err := acpLaunchWithPlan(ctx, resolve, nativePlan); err != nil {
				b.Fatal(err)
			}
			b.ReportAllocs()
			for b.Loop() {
				if name == "cold" {
					b.StopTimer()
					if err := os.RemoveAll(staging); err != nil {
						b.Fatal(err)
					}
					if err := prepare(stage); err != nil {
						b.Fatal(err)
					}
					b.StartTimer()
				}
				launch, err := acpLaunchWithPlan(ctx, resolve, nativePlan)
				if err != nil || !launch.QueuesPrompts || !launch.Steers {
					b.Fatalf("Claude ACP bootstrap failed: %v", err)
				}
				rewrite, err := launch.PrepareSession()
				if err != nil || rewrite == nil {
					b.Fatalf("Claude ACP session setup failed: %v", err)
				}
				if bytes.Equal(rewrite(frame), frame) {
					b.Fatal("Claude ACP session settings were not applied")
				}
			}
		})
	}
}

func BenchmarkTerminalSessionSetup(b *testing.B) {
	home := b.TempDir()
	b.Setenv("HOME", home)
	b.Setenv("USERPROFILE", home)
	b.Setenv("CLAUDE_CONFIG_DIR", "")
	b.Setenv("AGENTPACK_HOME", b.TempDir())
	binary, err := os.Executable()
	if err != nil {
		b.Fatal(err)
	}
	b.Setenv("CLAUDE_CODE_PATH", binary)
	for _, name := range []string{"cold", "warm"} {
		b.Run(name, func(b *testing.B) {
			staging := filepath.Join(b.TempDir(), "staging")
			b.Setenv("AGENTPACK_STAGING_ROOT", staging)
			ctx := base.LaunchContext{ProjectRoot: b.TempDir(), SessionID: "fixture-state"}
			stage := base.StageContext{ProjectRoot: ctx.ProjectRoot, Mode: ctx.Mode}
			if err := prepare(stage); err != nil {
				b.Fatal(err)
			}
			if _, _, err := launch(ctx); err != nil {
				b.Fatal(err)
			}
			b.ReportAllocs()
			for b.Loop() {
				if name == "cold" {
					b.StopTimer()
					if err := os.RemoveAll(staging); err != nil {
						b.Fatal(err)
					}
					if err := prepare(stage); err != nil {
						b.Fatal(err)
					}
					b.StartTimer()
				}
				ctx.Arguments = resumeArgs("fixture-native-session")
				if command, _, err := launch(ctx); err != nil || len(command.Args) < 3 || command.Args[len(command.Args)-1] != "fixture-native-session" {
					b.Fatalf("Claude terminal resume setup failed: %v", err)
				}
			}
		})
	}
}
