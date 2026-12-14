//go:build (linux || darwin || windows) && (amd64 || arm64)

package native

import (
	"context"
	"crypto/sha256"
	"encoding/json"
	"fmt"
	"net/http"
	"net/http/httptest"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strings"
	"testing"

	"github.com/olegpustovit/agentpack/internal/lockfile"
)

func TestPMCargoLibrary(t *testing.T) {
	cargo, err := exec.LookPath("cargo")
	if err != nil {
		t.Skip("cargo is unavailable")
	}
	versionCmd := exec.Command(cargo, "--version")
	versionCmd.Dir = "../../rustlibs"
	version, err := versionCmd.Output()
	var major, minor int
	if n, _ := fmt.Sscanf(string(version), "cargo %d.%d", &major, &minor); err != nil || n != 2 || major < 1 || major == 1 && minor < 99 {
		t.Skipf("Rust workspace requires Cargo 1.99 or newer (got %q, %v)", version, err)
	}
	target := t.TempDir()
	build := exec.Command(cargo, "build", "-p", "ap_pm", "--locked", "--offline", "--target-dir", target)
	build.Dir = versionCmd.Dir
	if output, err := build.CombinedOutput(); err != nil {
		t.Fatalf("build libap_pm: %v\n%s", err, output)
	}
	name := pmLibraryName()
	if runtime.GOOS == "windows" {
		name = strings.TrimPrefix(name, "lib") // Cargo emits ap_pm.dll.
	}
	path := filepath.Join(target, "debug", name)
	t.Run("release upgrade", func(t *testing.T) { testPMUpgrade(t, path) })
	t.Run("installed manifest", func(t *testing.T) {
		root := t.TempDir()
		const version = "1.0.0"
		dir := filepath.Join(root, "agentpack-libs", "pm", version)
		if err := os.MkdirAll(dir, 0o755); err != nil {
			t.Fatal(err)
		}
		data, err := os.ReadFile(path)
		if err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(filepath.Join(dir, pmLibraryName()), data, 0o755); err != nil {
			t.Fatal(err)
		}
		for _, tc := range []struct {
			name   string
			digest [sha256.Size]byte
			want   bool
		}{
			{name: "match", digest: sha256.Sum256(data), want: true},
			{name: "mismatch"},
		} {
			t.Run(tc.name, func(t *testing.T) {
				manifest, err := json.Marshal(releaseManifest{ABIMajor: pmABIMajor, Libraries: []releaseLibrary{{
					Name: "pm", Version: version, SHA256: map[string]string{runtime.GOOS + "/" + runtime.GOARCH: fmt.Sprintf("%x", tc.digest)},
				}}})
				if err != nil {
					t.Fatal(err)
				}
				if err := os.WriteFile(filepath.Join(root, "release-manifest.json"), manifest, 0o644); err != nil {
					t.Fatal(err)
				}
				pm := findInstalledPM(root)
				if pm != nil {
					pm.unload()
				}
				if (pm != nil) != tc.want {
					t.Fatalf("installed PM loaded = %t, want %t", pm != nil, tc.want)
				}
			})
		}
	})
	t.Setenv("AGENTPACK_LIB_PM", path)
	pm := findPM()
	if pm == nil {
		_, err := loadPM(path)
		t.Fatalf("find libap_pm via override %s: %v", path, err)
	}
	defer pm.unload()
	if got := pm.info.major; got != 1 {
		t.Fatalf("ABI major = %d, want 1", got)
	}
	savedPM := processPM
	t.Cleanup(func() { processPM = savedPM })
	processPM = func() *pmLibrary { return pm }
	t.Setenv("AGENTPACK_IMPL_PM", "")

	root := t.TempDir()
	const emptyTree = "sha256-tree-v2:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
	lock := lockfile.PackLock{Packages: []lockfile.Package{{
		Module: "github.com/acme/demo/plugins/demo", Kind: lockfile.PackagePlugin,
		URL: "https://github.com/acme/demo", Owner: "ACME", Repo: "Demo", Path: "plugins/demo", Commit: " ABCDEF ",
		CacheKey: "eebc115e14241e315fb57e853be1c77e0488b1af9ef00889a3c71a9852761865", ContentHash: emptyTree,
	}}}
	if digest, err := TreeDigest(root); err != nil || digest != emptyTree {
		t.Fatalf("empty tree digest = %q, %v; want %q", digest, err, emptyTree)
	}
	if !CheckLockEntries(lock) {
		t.Fatal("libap_pm did not accept the valid lock")
	}
	if checked, matched := VerifyPackage(root, emptyTree); !checked || !matched {
		t.Fatalf("VerifyPackage on empty tree = %v, %v; want match", checked, matched)
	}
	if err := os.WriteFile(filepath.Join(root, "file"), []byte("edited"), 0o644); err != nil {
		t.Fatal(err)
	}
	if checked, matched := VerifyPackage(root, emptyTree); !checked || matched {
		t.Fatalf("VerifyPackage on edited tree = %v, %v; want mismatch", checked, matched)
	}
	if checked, matched := VerifyPackage(filepath.Join(root, "missing"), emptyTree); checked || matched {
		t.Fatalf("VerifyPackage on missing tree = %v, %v; want Go diagnostics", checked, matched)
	}
	if runtime.GOOS != "windows" {
		if allowed, checked := ArchiveLink("scripts", "../README.md"); !allowed || !checked {
			t.Fatalf("ArchiveLink for a sibling = %t, %t", allowed, checked)
		}
		if allowed, checked := ArchiveLink("", "/README.md"); allowed || !checked {
			t.Fatalf("ArchiveLink for an absolute target = %t, %t", allowed, checked)
		}

		if files, ok := StageFiles(root); !ok || len(files) != 1 || files[0] != "file" {
			t.Fatalf("StageFiles = %q, %t; want [file], true", files, ok)
		}
		if err := os.Symlink("file", filepath.Join(root, "link")); err != nil {
			t.Fatal(err)
		}
		if files, ok := StageFiles(root); ok {
			t.Fatalf("StageFiles accepted a symlink: %q", files)
		}
	}

	if wave, ok := ResolveWave("b\x00a\x00b\x00c\x00"); !ok || strings.Join(wave, ",") != "b,a,c" {
		t.Fatalf("ResolveWave = %q, %t; want [b a c], true", wave, ok)
	}

	lock.Packages[0].Commit = "123456"
	if CheckLockEntries(lock) {
		t.Fatal("libap_pm accepted a changed commit with the old cache key")
	}
	lock.Packages[0].Commit = " ABCDEF "

	call := pm.call
	t.Run("unsupported", func(t *testing.T) {
		pm.call = func(uintptr, uint32, *apBuf, uintptr, *apBuf, uintptr) int32 { return pmUnsupported }
		defer func() { pm.call = call }()
		checkPMFallback(t, lock, root, emptyTree)
	})
	t.Run("forced Go", func(t *testing.T) {
		t.Setenv("AGENTPACK_IMPL_PM", "go")
		checkPMFallback(t, lock, root, emptyTree)
	})
	t.Run("missing library", func(t *testing.T) {
		t.Setenv("AGENTPACK_LIB_PM", filepath.Join(target, "missing"))
		processPM = findPM
		defer func() { processPM = func() *pmLibrary { return pm } }()
		checkPMFallback(t, lock, root, emptyTree)
	})
}

func checkPMFallback(t *testing.T, lock lockfile.PackLock, root, expected string) {
	t.Helper()
	if got, err := TreeDigest(root); err != nil || got != "" {
		t.Fatalf("TreeDigest = %q, %v; want fallback", got, err)
	}
	if CheckLockEntries(lock) {
		t.Fatal("CheckLockEntries accepted the lock without falling back")
	}
	if _, ok := ResolveWave("a\x00"); ok {
		t.Fatal("ResolveWave succeeded without falling back")
	}
	if _, checked := ArchiveLink("scripts", "../README.md"); checked {
		t.Fatal("ArchiveLink succeeded without falling back")
	}
	if _, ok := StageFiles(root); ok {
		t.Fatal("StageFiles succeeded without falling back")
	}
	if checked, matched := VerifyPackage(root, expected); checked || matched {
		t.Fatalf("VerifyPackage = %v, %v; want fallback", checked, matched)
	}
}

func testPMUpgrade(t *testing.T, path string) {
	t.Helper()
	home := t.TempDir()
	t.Setenv("AGENTPACK_HOME", home)
	data, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	digest := sha256.Sum256(data)
	target := runtime.GOOS + "/" + runtime.GOARCH
	mux := http.NewServeMux()
	for _, release := range []struct{ version, hash string }{
		{"1.0.0", fmt.Sprintf("%x", digest)},
		{"1.0.1", strings.Repeat("0", 64)},
		{"1.0.2", fmt.Sprintf("%x", digest)},
	} {
		prefix := "/" + release.version + "/"
		pin, err := json.Marshal(releaseManifest{ABIMajor: pmABIMajor, Libraries: []releaseLibrary{{
			Name: "pm", Version: release.version, SHA256: map[string]string{target: release.hash},
		}}})
		if err != nil {
			t.Fatal(err)
		}
		mux.HandleFunc(prefix+"release-manifest.json", func(w http.ResponseWriter, _ *http.Request) { _, _ = w.Write(pin) })
		name := pmLibraryName()
		suffix := filepath.Ext(name)
		asset := strings.TrimSuffix(name, suffix) + "-" + strings.ReplaceAll(target, "/", "_") + suffix
		mux.HandleFunc(prefix+asset, func(w http.ResponseWriter, _ *http.Request) { _, _ = w.Write(data) })
	}
	server := httptest.NewServer(mux)
	defer server.Close()
	ctx := context.Background()
	upgrade := func(version string) error {
		return upgradePM(ctx, server.Client(), server.URL+"/"+version+"/", home, version)
	}
	for _, version := range []string{"1.0.0", "1.0.0"} {
		if err := upgrade(version); err != nil {
			t.Fatal(err)
		}
	}
	if err := upgrade("1.0.1"); err == nil || !strings.Contains(err.Error(), "SHA-256 mismatch") {
		t.Fatalf("tampered upgrade: %v", err)
	}
	pin, err := os.ReadFile(filepath.Join(home, "libs.lock"))
	if err != nil {
		t.Fatal(err)
	}
	entry, _, err := pmRelease(pin)
	if err != nil || entry.Version != "1.0.0" {
		t.Fatalf("active release = %q, %v", entry.Version, err)
	}
	first := findUpgradedPM()
	if first == nil {
		t.Fatal("could not load first PM release")
	}
	defer first.unload()
	if err := upgrade("1.0.2"); err != nil {
		t.Fatal(err)
	}
	if _, err := os.Stat(upgradedPMPath(home, "1.0.0", digest)); err != nil {
		t.Fatal(err)
	}
	latest := findUpgradedPM()
	if latest == nil {
		t.Fatal("could not load upgraded PM release")
	}
	latest.unload()
}
