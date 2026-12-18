package cache

import (
	"bytes"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"testing"

	"github.com/olegpustovit/agentpack/internal/manifest"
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
		{"invalid UTF-8", "{\"name\":\"\xff\"}", true, true},
		{"deep value", `{"extra":` + strings.Repeat("[", 130) + "null" + strings.Repeat("]", 130) + "}", true, true},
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

func TestNormalizeProjectManifestParity(t *testing.T) {
	for _, tc := range []struct {
		name, projectDir, toml string
		valid, native, decoded bool
	}{
		{"directory defaults", "demo", "[dependencies]\n", true, true, true},
		{"metadata and dependency", "demo", "name = \"A & B\"\nversion = '2.0.0'\ndescription = \"line\\n\\u2028\\u0000\\U0001f680\"\n[dependencies]\nlocal = {path = 'pkg'}\n", true, true, true},
		{"app manifest", "demo", "[apps.dev]\nrun = 'echo hello'\n", true, true, true},
		{"invalid app manifest", "demo", "[apps.dev]\nrun = ''\n", false, false, true},
		{"multiline modes", "demo", "[modes.default]\nenable = [\n 'skill:demo',\n]\n", true, true, true},
		{"invalid syntax", "demo", "[dependencies", false, false, false},
		{"invalid dependency", "demo", "[dependencies]\nlocal = {path = 7}\n", false, false, false},
		{"non-UTF-8 basename", "demo\xff", "[dependencies]\n", true, true, true},
	} {
		t.Run(tc.name, func(t *testing.T) {
			if tc.name == "non-UTF-8 basename" && runtime.GOOS != "linux" {
				t.Skip("requires Linux raw filename bytes")
			}
			fixture := func() string {
				root := filepath.Join(t.TempDir(), tc.projectDir)
				writeTestFile(t, filepath.Join(root, "agentpack.toml"), tc.toml)
				writeTestFile(t, filepath.Join(root, ".mcp.json"), "{}")
				return root
			}
			candidate, baseline := fixture(), fixture()
			if backend := os.Getenv("AGENTPACK_TEST_PM_PROJECT_MANIFEST"); backend != "" {
				var decoded struct{ Name string }
				handled := native.DecodeProjectManifest([]byte(tc.toml), tc.projectDir, &decoded)
				if want := backend == "native" && tc.decoded; handled != want {
					t.Fatalf("native manifest decode = %t, want %t", handled, want)
				}
			}
			project, parseErr := manifest.Load(candidate)
			if (parseErr == nil) != tc.valid {
				t.Fatalf("fixture TOML validation = %v", parseErr)
			}
			if mode := os.Getenv("AGENTPACK_TEST_PM_PROJECT_STUBS"); tc.valid && mode != "" {
				_, _, handled := native.ProjectManifestStubs(project.Name, project.Version, project.Description)
				if want := mode == "native" && tc.native; handled != want {
					t.Fatalf("native project dispatch = %t, want %t", handled, want)
				}
			}
			prepared, checked, candidateErr := prepareFetchedTree(candidate, "")
			if backend := os.Getenv("AGENTPACK_TEST_PM_PROJECT_PREPARE"); backend != "" {
				if want := backend == "native" && (tc.native || !tc.valid); checked != want {
					t.Fatalf("native preparation = %t, want %t (error %v)", checked, want, candidateErr)
				}
			}
			if !checked && candidateErr == nil {
				candidateErr = NormalizePluginLayout(candidate)
			}
			t.Setenv("AGENTPACK_IMPL_PM", "go")
			baselineErr := NormalizePluginLayout(baseline)
			if (candidateErr == nil) != tc.valid || (baselineErr == nil) != tc.valid {
				t.Fatalf("normalize candidate: %v; Go: %v", candidateErr, baselineErr)
			}
			if !tc.valid && candidateErr.Error() != baselineErr.Error() && !(tc.name == "invalid syntax" && strings.HasPrefix(candidateErr.Error(), "parse agentpack.toml: invalid TOML")) {
				t.Fatalf("validation diagnostic: %v, want %v", candidateErr, baselineErr)
			}
			for _, relative := range []string{".claude-plugin/plugin.json", ".cursor-plugin/plugin.json", ".codex-plugin/plugin.json", "mcp.json"} {
				got, gotErr := os.ReadFile(filepath.Join(candidate, relative))
				want, wantErr := os.ReadFile(filepath.Join(baseline, relative))
				if !tc.valid {
					if !os.IsNotExist(gotErr) || !os.IsNotExist(wantErr) {
						t.Fatalf("failed validation created %s: %v, %v", relative, gotErr, wantErr)
					}
					continue
				}
				if gotErr != nil || wantErr != nil || !bytes.Equal(got, want) {
					t.Fatalf("%s: candidate %q (%v), Go %q (%v)", relative, got, gotErr, want, wantErr)
				}
			}
			if tc.valid && checked {
				want, err := TreeDigest(baseline)
				if err != nil || prepared.Digest != want || prepared.InvalidLayout || prepared.Mismatch {
					t.Fatalf("prepared = %+v, want %s (error %v)", prepared, want, err)
				}
			}
		})
	}
}

func BenchmarkNormalizeProjectManifests(b *testing.B) {
	root := b.TempDir()
	if err := os.WriteFile(filepath.Join(root, "agentpack.toml"), []byte("name = 'demo'\nversion = '2.0.0'\ndescription = 'Local project'\n[dependencies]\n"), 0o644); err != nil {
		b.Fatal(err)
	}
	paths := []string{ClaudePluginManifestPath(root), CursorPluginManifestPath(root), CodexPluginManifestPath(root)}
	b.ReportAllocs()
	for b.Loop() {
		if err := NormalizePluginLayout(root); err != nil {
			b.Fatal(err)
		}
		b.StopTimer()
		for _, path := range paths {
			if err := os.Remove(path); err != nil {
				b.Fatal(err)
			}
		}
		b.StartTimer()
	}
}
