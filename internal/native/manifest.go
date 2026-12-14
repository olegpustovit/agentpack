package native

import (
	"bytes"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os"
	"runtime"
)

type releaseManifest struct {
	ABIMajor  uint16           `json:"abi_major"`
	Libraries []releaseLibrary `json:"libraries"`
}

type releaseLibrary struct {
	Name    string            `json:"name"`
	Version string            `json:"version"`
	SHA256  map[string]string `json:"sha256"`
}

// verifyLibraryManifest checks a candidate before opening it. An absent manifest
// allows the caller to continue with the normal library load and ABI probe.
func verifyLibraryManifest(manifestPath, libraryPath, name, version string, abiMajor uint16) error {
	data, err := os.ReadFile(manifestPath)
	if errors.Is(err, os.ErrNotExist) {
		return nil
	}
	if err != nil {
		return fmt.Errorf("read native release manifest %q: %w", manifestPath, err)
	}
	return verifyLibraryManifestData(data, manifestPath, libraryPath, name, version, abiMajor)
}

func verifyLibraryManifestData(data []byte, manifestPath, libraryPath, name, version string, abiMajor uint16) error {
	var manifest releaseManifest
	if err := json.Unmarshal(data, &manifest); err != nil {
		return fmt.Errorf("parse native release manifest %q: %w", manifestPath, err)
	}
	if manifest.ABIMajor == 0 || manifest.ABIMajor != abiMajor {
		return fmt.Errorf("native release manifest %q: ABI major %d, want %d", manifestPath, manifest.ABIMajor, abiMajor)
	}

	target := runtime.GOOS + "/" + runtime.GOARCH
	var hash string
	for _, library := range manifest.Libraries {
		if library.Name == name && library.Version == version {
			hash = library.SHA256[target]
			break
		}
	}
	want, err := hex.DecodeString(hash)
	if err != nil || len(want) != sha256.Size {
		return fmt.Errorf("native release manifest %q: missing or invalid SHA-256 for %s %s on %s", manifestPath, name, version, target)
	}

	return verifyLibraryHash(libraryPath, want)
}

func verifyLibraryHash(libraryPath string, want []byte) error {
	file, err := os.Open(libraryPath)
	if err != nil {
		return fmt.Errorf("open native library %q for verification: %w", libraryPath, err)
	}
	defer file.Close()
	digest := sha256.New()
	if _, err := io.Copy(digest, file); err != nil {
		return fmt.Errorf("hash native library %q: %w", libraryPath, err)
	}
	if got := digest.Sum(nil); !bytes.Equal(got, want) {
		return fmt.Errorf("native library %q: SHA-256 %x, want %x", libraryPath, got, want)
	}
	return nil
}
