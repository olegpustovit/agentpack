package native

import (
	"fmt"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"testing"
)

func TestVerifyLibraryManifest(t *testing.T) {
	const validSHA256 = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
	dir := t.TempDir()
	libraryPath := filepath.Join(dir, "library")
	if err := os.WriteFile(libraryPath, []byte("abc"), 0644); err != nil {
		t.Fatal(err)
	}
	target := runtime.GOOS + "/" + runtime.GOARCH
	manifest := func(abi int, version, target, sha256 string) string {
		return fmt.Sprintf(`{"abi_major":%d,"libraries":[{"name":"pm","version":%q,"sha256":{%q:%q}}]}`, abi, version, target, sha256)
	}
	for _, tt := range []struct {
		name    string
		data    string
		wantErr string
	}{
		{name: "absent manifest", wantErr: "read native release manifest"},
		{name: "matching library", data: manifest(1, "1.2.3", target, validSHA256)},
		{name: "wrong ABI", data: manifest(2, "1.2.3", target, validSHA256), wantErr: "ABI major 2, want 1"},
		{name: "wrong SHA-256", data: manifest(1, "1.2.3", target, strings.Repeat("0", 64)), wantErr: "SHA-256 ba7816"},
		{name: "malformed SHA-256", data: manifest(1, "1.2.3", target, strings.Repeat("g", 64)), wantErr: "invalid SHA-256"},
		{name: "missing target", data: manifest(1, "1.2.3", "other/arch", validSHA256), wantErr: "missing or invalid SHA-256"},
		{name: "missing version", data: manifest(1, "1.2.4", target, validSHA256), wantErr: "missing or invalid SHA-256"},
		{name: "malformed JSON", data: "{", wantErr: "parse native release manifest"},
	} {
		t.Run(tt.name, func(t *testing.T) {
			manifestPath := filepath.Join(t.TempDir(), "manifest.json")
			if tt.data != "" {
				if err := os.WriteFile(manifestPath, []byte(tt.data), 0644); err != nil {
					t.Fatal(err)
				}
			}
			err := verifyLibraryManifest(manifestPath, libraryPath, "pm", "1.2.3", 1)
			if tt.wantErr == "" {
				if err != nil {
					t.Fatal(err)
				}
			} else if err == nil || !strings.Contains(err.Error(), tt.wantErr) {
				t.Fatalf("verifyLibraryManifest error = %v, want %q", err, tt.wantErr)
			}
		})
	}
}
