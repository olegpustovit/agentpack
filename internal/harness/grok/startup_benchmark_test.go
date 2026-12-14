package grok

import (
	"os"
	"path/filepath"
	"testing"

	base "github.com/olegpustovit/agentpack/internal/harness"
	"github.com/olegpustovit/agentpack/internal/mode"
)

func BenchmarkACPLaunchSetup(b *testing.B) {
	home := b.TempDir()
	b.Setenv("HOME", home)
	b.Setenv("USERPROFILE", home)
	b.Setenv("AGENTPACK_HOME", b.TempDir())
	b.Setenv("AGENTPACK_STAGING_ROOT", b.TempDir())
	binary, err := os.Executable()
	if err != nil {
		b.Fatal(err)
	}
	b.Setenv("GROK_PATH", binary)
	shared, err := sharedCredentialsDir()
	if err != nil {
		b.Fatal(err)
	}
	if err := os.MkdirAll(shared, 0o700); err != nil {
		b.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(shared, "auth.json"), []byte(`{"token":"fixture"}`), 0o600); err != nil {
		b.Fatal(err)
	}
	for _, name := range []string{"cold", "warm"} {
		b.Run(name, func(b *testing.B) {
			project := b.TempDir()
			ctx := base.LaunchContext{ProjectRoot: project, WorkspaceRoot: project, Mode: mode.ImplicitEffective(), CodeMode: true}
			staged, err := StagingHome(project, ctx.Mode.Name())
			if err != nil {
				b.Fatal(err)
			}
			if _, err := acpLaunch(ctx); err != nil {
				b.Fatal(err)
			}
			b.ReportAllocs()
			for b.Loop() {
				if name == "cold" {
					b.StopTimer()
					if err := os.RemoveAll(staged); err != nil {
						b.Fatal(err)
					}
					b.StartTimer()
				}
				launch, err := acpLaunch(ctx)
				if err != nil || launch.AuthenticateMethodID != "grok.com" || launch.Rewrite == nil || launch.AdaptAgent == nil || launch.Refuse == nil {
					b.Fatalf("Grok ACP setup failed: %v", err)
				}
			}
		})
	}
}
