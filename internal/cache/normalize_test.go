package cache

import (
	"bytes"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/olegpustovit/agentpack/internal/native"
)

func TestNormalizePluginManifestParity(t *testing.T) {
	for _, tc := range []struct {
		name, manifest string
		valid, native  bool
	}{
		{"defaults", "null", true, true},
		{"display and escapes", `{"name":"a\u2028\u0000\uD83D\uDE80","displayName":"<a>&","description":"\uD800\u0001\\\"","unknown":[null,true,{"negative":-9.1e-2}]}`, true, true},
		{"last duplicate wins", `{"name":"one","name":"two","version":"ignored","version":{},"displayName":3}`, true, true},
		{"invalid UTF-8", "{\"name\":\"\xff\"}", true, false},
		{"deep value", `{"extra":` + strings.Repeat("[", 130) + "null" + strings.Repeat("]", 130) + "}", true, false},
		{"overflow", `{"extra":[1e999]}`, false, false},
		{"non-object", "[]", false, false},
		{"invalid JSON", `{"name":"demo",}`, false, false},
	} {
		t.Run(tc.name, func(t *testing.T) {
			mode := os.Getenv("AGENTPACK_TEST_PM_NORMALIZATION")
			if mode == "native" || mode == "fallback" {
				_, _, handled := native.ManifestStubs([]byte(tc.manifest))
				if want := mode == "native" && tc.native; handled != want {
					t.Fatalf("native dispatch = %t, want %t", handled, want)
				}
			}
			fixture := func() string {
				root := t.TempDir()
				writeTestFile(t, CodexPluginManifestPath(root), tc.manifest)
				writeTestFile(t, filepath.Join(root, ".mcp.json"), "{}")
				return root
			}
			candidate, baseline := fixture(), fixture()
			candidateErr := NormalizePluginLayout(candidate)
			t.Setenv("AGENTPACK_IMPL_PM", "go")
			baselineErr := NormalizePluginLayout(baseline)
			if (candidateErr == nil) != tc.valid || (baselineErr == nil) != tc.valid {
				t.Fatalf("normalize candidate: %v; Go: %v", candidateErr, baselineErr)
			}
			for _, relative := range []string{".claude-plugin/plugin.json", ".cursor-plugin/plugin.json", "mcp.json"} {
				got, gotErr := os.ReadFile(filepath.Join(candidate, relative))
				want, wantErr := os.ReadFile(filepath.Join(baseline, relative))
				if tc.valid {
					if gotErr != nil || wantErr != nil || !bytes.Equal(got, want) {
						t.Fatalf("%s: candidate %q (%v), Go %q (%v)", relative, got, gotErr, want, wantErr)
					}
				} else if !os.IsNotExist(gotErr) || !os.IsNotExist(wantErr) {
					t.Fatalf("failed normalization created %s: candidate %v, Go %v", relative, gotErr, wantErr)
				}
			}
		})
	}
}

func BenchmarkPluginManifestStubs(b *testing.B) {
	root := b.TempDir()
	path := CodexPluginManifestPath(root)
	if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
		b.Fatal(err)
	}
	if err := os.WriteFile(path, []byte(`{"name":"demo","version":"1.0.0","displayName":"Demo","description":"A demo","skills":["skills/demo"]}`), 0o644); err != nil {
		b.Fatal(err)
	}
	if _, _, err := pluginManifestStubs(path); err != nil {
		b.Fatal(err)
	}
	b.ReportAllocs()
	for b.Loop() {
		if _, _, err := pluginManifestStubs(path); err != nil {
			b.Fatal(err)
		}
	}
}
