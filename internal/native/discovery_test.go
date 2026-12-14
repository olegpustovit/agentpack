package native

import (
	"crypto/sha256"
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"runtime"
	"slices"
	"testing"
)

func TestDiscoverInstalledLibraries(t *testing.T) {
	for _, name := range []string{"db", "harness_agy"} {
		t.Run(name, func(t *testing.T) {
			parent, err := filepath.EvalSymlinks(t.TempDir())
			if err != nil {
				t.Fatal(err)
			}
			adjacent := filepath.Join(parent, "bin")
			exe := filepath.Join(adjacent, "agentpack")
			filename := "libap_" + name + ".so"
			switch runtime.GOOS {
			case "darwin":
				filename = "libap_" + name + ".dylib"
			case "windows":
				filename = "ap_" + name + ".dll"
			}
			writeLibrary := func(root string, bytes []byte) string {
				t.Helper()
				path := filepath.Join(root, "agentpack-libs", name, "1.2.3", filename)
				if err := os.MkdirAll(filepath.Dir(path), 0755); err != nil {
					t.Fatal(err)
				}
				if err := os.WriteFile(path, bytes, 0644); err != nil {
					t.Fatal(err)
				}
				return path
			}
			contents := []byte("library content")
			adjacentPath := writeLibrary(adjacent, contents)
			parentPath := writeLibrary(parent, contents)
			manifest, err := json.Marshal(releaseManifest{ABIMajor: 1, Libraries: []releaseLibrary{{
				Name: name, Version: "1.2.3", SHA256: map[string]string{runtime.GOOS + "/" + runtime.GOARCH: fmt.Sprintf("%x", sha256.Sum256(contents))},
			}}})
			if err != nil {
				t.Fatal(err)
			}
			for _, root := range []string{adjacent, parent} {
				if err := os.WriteFile(filepath.Join(root, "release-manifest.json"), manifest, 0644); err != nil {
					t.Fatal(err)
				}
			}
			check := func(reject string, want ...string) {
				t.Helper()
				var visited []string
				found := findInstalledLibrary(exe, name, 1, func(path string) bool {
					visited = append(visited, path)
					return path != reject
				})
				if !found || !slices.Equal(visited, want) {
					t.Fatalf("discovery = %t, candidates %q; want %q", found, visited, want)
				}
			}
			check("", adjacentPath)
			if runtime.GOOS != "windows" {
				if err := os.WriteFile(exe, nil, 0755); err != nil {
					t.Fatal(err)
				}
				alias := filepath.Join(t.TempDir(), "ap")
				if err := os.Symlink(exe, alias); err != nil {
					t.Fatal(err)
				}
				target := exe
				exe = alias
				check("", adjacentPath)
				exe = target
			}
			check(adjacentPath, adjacentPath, parentPath)
			writeLibrary(adjacent, []byte("digest mismatch"))
			check("", parentPath)
			if err := os.Remove(filepath.Join(adjacent, "release-manifest.json")); err != nil {
				t.Fatal(err)
			}
			check("", adjacentPath)
		})
	}
}
