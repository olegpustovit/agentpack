//go:build (linux || darwin || windows) && (amd64 || arm64)

package native

import (
	"crypto/sha256"
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"runtime"
	"testing"
)

func TestSecretCodecNativeInterop(t *testing.T) {
	lib := os.Getenv("AGENTPACK_TEST_SECRETS_LIBRARY")
	if lib == "" {
		t.Skip("set AGENTPACK_TEST_SECRETS_LIBRARY to a locally built ap_secrets library")
	}
	manifest := filepath.Join(t.TempDir(), "release-manifest.json")
	const version = "0.1.0"
	if _, err := LoadSecretCodec(manifest, lib, version); err == nil {
		t.Fatal("loaded libap_secrets without a manifest")
	}
	contents, err := os.ReadFile(lib)
	if err != nil {
		t.Fatal(err)
	}
	data, err := json.Marshal(releaseManifest{ABIMajor: 1, Libraries: []releaseLibrary{{
		Name: "secrets", Version: version, SHA256: map[string]string{
			runtime.GOOS + "/" + runtime.GOARCH: fmt.Sprintf("%x", sha256.Sum256(contents)),
		},
	}}})
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(manifest, data, 0600); err != nil {
		t.Fatal(err)
	}
	if _, err := LoadSecretCodec(manifest, lib, "wrong-version"); err == nil {
		t.Fatal("loaded libap_secrets with an unpinned version")
	}
	native, err := LoadSecretCodec(manifest, lib, version)
	if err != nil {
		t.Fatal(err)
	}
	t.Run("native write Go read", func(t *testing.T) { checkSecretCodec(t, native, SecretCodec{}) })
	t.Run("Go write native read", func(t *testing.T) { checkSecretCodec(t, SecretCodec{}, native) })
}
