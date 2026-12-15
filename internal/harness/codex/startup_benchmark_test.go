package codex

import (
	"context"
	"os"
	"path/filepath"
	"testing"

	base "github.com/olegpustovit/agentpack/internal/harness"
)

func BenchmarkACPAdapterSetup(b *testing.B) {
	user := b.TempDir()
	b.Setenv("HOME", user)
	b.Setenv("USERPROFILE", user)
	b.Setenv("AGENTPACK_HOME", b.TempDir())
	b.Setenv("AGENTPACK_STAGING_ROOT", b.TempDir())
	b.Setenv("CODEX_CONFIG", "{}")
	adapter := filepath.Join(b.TempDir(), "codex-acp.cjs")
	if err := os.WriteFile(adapter, nil, 0o600); err != nil {
		b.Fatal(err)
	}
	resolve := func(context.Context, string) (string, error) { return adapter, nil }
	for _, name := range []string{"cold", "warm"} {
		b.Run(name, func(b *testing.B) {
			ctx := base.LaunchContext{ProjectRoot: b.TempDir(), CodeMode: true, ReplaceSubagents: true}
			set, err := generations(ctx.ProjectRoot, ctx.Mode.Name())
			if err != nil {
				b.Fatal(err)
			}
			b.Cleanup(func() { _ = os.RemoveAll(set.Directory) })
			stage := func() {
				generation, err := set.Begin()
				if err != nil {
					b.Fatal(err)
				}
				defer generation.Abort()
				for name, data := range map[string]string{"config.toml": "", codeModeCatalogFile: "{\"models\":[]}"} {
					if err := os.WriteFile(filepath.Join(generation.Root(), name), []byte(data), 0o600); err != nil {
						b.Fatal(err)
					}
				}
				if err := generation.Commit(); err != nil {
					b.Fatal(err)
				}
			}
			if name == "warm" {
				stage()
			}
			b.ReportAllocs()
			for b.Loop() {
				b.StopTimer()
				if name == "cold" {
					stage()
				}
				b.StartTimer()
				launch, err := acpLaunchWithPlan(ctx, resolve, nativePlan)
				b.StopTimer()
				if err != nil || !launch.Steers || launch.QueuesPrompts {
					b.Fatalf("Codex ACP bootstrap failed: %v", err)
				}
				if err := launch.Release(); err != nil {
					b.Fatal(err)
				}
				b.StartTimer()
			}
		})
	}
}
