package cache

import (
	"encoding/json"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"testing"

	"github.com/olegpustovit/agentpack/internal/manifest"
)

func TestNormalizePluginManifestParity(t *testing.T) {
	for _, tc := range []struct {
		name, manifest string
		valid          bool
	}{
		{"defaults", "null", true},
		{"display and escapes", `{"name":"a\u2028\u0000\uD83D\uDE80","displayName":"<a>&","description":"\uD800\u0001\\\"","unknown":[null,true,{"negative":-9.1e-2}]}`, true},
		{"last duplicate wins", `{"name":"one","name":"two","version":"ignored","version":{},"displayName":3}`, true},
		{"invalid UTF-8", "{\"name\":\"\xff\"}", true},
		{"deep value", `{"extra":` + strings.Repeat("[", 130) + "null" + strings.Repeat("]", 130) + "}", true},
		{"overflow", `{"extra":[1e999]}`, false},
		{"non-object", "[]", false},
		{"invalid JSON", `{"name":"demo",}`, false},
	} {
		t.Run(tc.name, func(t *testing.T) {
			fixture := func() string {
				root := t.TempDir()
				writeTestFile(t, CodexPluginManifestPath(root), tc.manifest)
				writeTestFile(t, filepath.Join(root, ".mcp.json"), "{}")
				return root
			}
			root := fixture()
			err := NormalizePluginLayout(root)
			if (err == nil) != tc.valid {
				t.Fatalf("normalize candidate: %v", err)
			}
			for _, relative := range []string{".claude-plugin/plugin.json", ".cursor-plugin/plugin.json", "mcp.json"} {
				data, readErr := os.ReadFile(filepath.Join(root, relative))
				if !tc.valid {
					if !os.IsNotExist(readErr) {
						t.Fatalf("failed normalization created %s: %v", relative, readErr)
					}
					continue
				}
				if readErr != nil || !json.Valid(data) {
					t.Fatalf("invalid normalized %s: %q, %v", relative, data, readErr)
				}
			}
		})
	}
}

func TestNormalizeProjectManifestParity(t *testing.T) {
	for _, tc := range []struct {
		name, projectDir, toml string
		valid                  bool
	}{
		{"directory defaults", "demo", "[dependencies]\n", true},
		{"metadata and dependency", "demo", "name = \"A & B\"\nversion = '2.0.0'\ndescription = \"line\\n\\u2028\\u0000\\U0001f680\"\n[dependencies]\nlocal = {path = 'pkg'}\n", true},
		{"app manifest", "demo", "[apps.dev]\nrun = 'echo hello'\n", true},
		{"invalid app manifest", "demo", "[apps.dev]\nrun = ''\n", false},
		{"multiline modes", "demo", "[modes.default]\nenable = [\n 'skill:demo',\n]\n", true},
		{"invalid syntax", "demo", "[dependencies", false},
		{"invalid dependency", "demo", "[dependencies]\nlocal = {path = 7}\n", false},
		{"non-UTF-8 basename", "demo\xff", "[dependencies]\n", true},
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
			root := fixture()
			project, parseErr := manifest.Load(root)
			if (parseErr == nil) != tc.valid {
				t.Fatalf("fixture TOML validation = %v", parseErr)
			}
			prepared, prepErr := prepareFetchedTree(root, "")
			if (prepErr == nil) != tc.valid {
				t.Fatalf("prepare: %v", prepErr)
			}
			if tc.valid {
				computed, err := TreeDigest(root)
				if err != nil || prepared.Digest != computed || prepared.InvalidLayout || prepared.Mismatch {
					t.Fatalf("prepared = %+v, want %s (error %v)", prepared, computed, err)
				}
			}
			for _, relative := range []string{".claude-plugin/plugin.json", ".cursor-plugin/plugin.json", ".codex-plugin/plugin.json", "mcp.json"} {
				data, err := os.ReadFile(filepath.Join(root, relative))
				if !tc.valid {
					if !os.IsNotExist(err) {
						t.Fatalf("failed validation created %s: %v", relative, err)
					}
					continue
				}
				var metadata struct{ Name, Version, Description string }
				if err != nil || json.Unmarshal(data, &metadata) != nil {
					t.Fatalf("invalid normalized %s: %q, %v", relative, data, err)
				}
				if relative != "mcp.json" && (metadata.Name != strings.ToValidUTF8(project.Name, "�") || metadata.Version != project.Version || metadata.Description != project.Description) {
					t.Fatalf("normalized %s metadata %+v, want %+v", relative, metadata, project)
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
