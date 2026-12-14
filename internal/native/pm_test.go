//go:build (linux || darwin || windows) && (amd64 || arm64)

package native

import (
	"fmt"
	"os/exec"
	"path/filepath"
	"runtime"
	"strings"
	"testing"
)

func TestPMCargoLibrary(t *testing.T) {
	cargo, err := exec.LookPath("cargo")
	if err != nil {
		t.Skip("cargo is unavailable")
	}
	version, err := exec.Command(cargo, "--version").Output()
	var major, minor int
	if n, _ := fmt.Sscanf(string(version), "cargo %d.%d", &major, &minor); err != nil || n != 2 || major < 1 || major == 1 && minor < 99 {
		t.Skipf("Rust workspace requires Cargo 1.99 or newer (got %q, %v)", version, err)
	}
	target := t.TempDir()
	build := exec.Command(cargo, "build", "--manifest-path", "rustlibs/Cargo.toml", "-p", "ap_pm", "--locked", "--offline", "--target-dir", target)
	build.Dir = "../.."
	if output, err := build.CombinedOutput(); err != nil {
		t.Fatalf("build libap_pm: %v\n%s", err, output)
	}
	name := pmLibraryName()
	if runtime.GOOS == "windows" {
		name = strings.TrimPrefix(name, "lib") // Cargo emits ap_pm.dll.
	}
	path := filepath.Join(target, "debug", name)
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

	root := t.TempDir()
	call := pm.call
	var status int32
	pm.call = func(h uintptr, op uint32, in *apBuf, nin uintptr, out *apBuf, nout uintptr) int32 {
		status = call(h, op, in, nin, out, nout)
		return status
	}
	digest, err := pm.digest(root)
	if err != nil {
		t.Fatal(err)
	}
	t.Logf("libap_pm ABI major %d, digest op status %d", pm.info.major, status)
	const emptyTree = "sha256-tree-v2:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
	switch status {
	case 1:
		if digest != "" {
			t.Fatalf("unsupported digest = %q, want fallback", digest)
		}
	case 0: // Once the Rust workspace implements op 1.
		if digest != emptyTree {
			t.Fatalf("empty tree digest = %q, want %q", digest, emptyTree)
		}
	default:
		t.Fatalf("digest status = %d, want unsupported or success", status)
	}

	t.Setenv("AGENTPACK_IMPL_PM", "go")
	if got, err := TreeDigest(root); err != nil || got != "" {
		t.Fatalf("TreeDigest with Go forced = %q, %v; want fallback", got, err)
	}
}
