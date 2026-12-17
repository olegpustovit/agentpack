//go:build (linux || darwin || windows) && (amd64 || arm64)

package native

import (
	"crypto/sha256"
	"fmt"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"testing"
)

func TestCodeModeRejectsBrokenPin(t *testing.T) {
	home := t.TempDir()
	t.Setenv("AGENTPACK_HOME", home)
	data := []byte("invalid shared library")
	digest := sha256.Sum256(data)
	pin := releaseManifest{ABIMajor: 1, Libraries: []releaseLibrary{{
		Name: "codemode", Version: "0.1.0",
		SHA256: map[string]string{runtime.GOOS + "/" + runtime.GOARCH: fmt.Sprintf("%x", digest)},
	}}}
	if err := activateLibrary(t.Context(), home, "codemode", pin); err != nil {
		t.Fatal(err)
	}
	path := upgradedLibraryPath(home, "codemode", "0.1.0", digest)
	if err := os.MkdirAll(filepath.Dir(path), 0700); err != nil {
		t.Fatal(err)
	}
	for _, check := range []struct {
		payload      []byte
		hashMismatch bool
	}{{[]byte("tampered"), true}, {data, false}} {
		if err := os.WriteFile(path, check.payload, 0600); err != nil {
			t.Fatal(err)
		}
		var reported error
		library := InstalledCodeMode(func(err error) { reported = err })
		if library != nil || reported == nil || strings.Contains(reported.Error(), "SHA-256") != check.hashMismatch {
			t.Fatalf("expected fallback with verification or load error, got %v, %v", library, reported)
		}
	}
}
