package native

import (
	"context"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"runtime"
	"time"

	"github.com/Masterminds/semver/v3"
	"github.com/gofrs/flock"
	"github.com/olegpustovit/agentpack/internal/paths"
)

// Keep the PM manifest at the top level so older binaries can still read it.
type libraryLock struct {
	releaseManifest
	Pins map[string]releaseManifest `json:"pins,omitempty"`
}

func readLibraryLock(path string) (libraryLock, error) {
	var lock libraryLock
	data, err := os.ReadFile(path)
	if err != nil {
		return lock, err
	}
	if err := json.Unmarshal(data, &lock); err != nil {
		return lock, fmt.Errorf("parse native library lock %q: %w", path, err)
	}
	return lock, nil
}

func activateLibrary(ctx context.Context, home, name string, manifest releaseManifest) error {
	path := filepath.Join(home, "libs.lock")
	guard := flock.New(path + ".guard")
	defer guard.Close()
	locked, err := guard.TryLockContext(ctx, 25*time.Millisecond)
	if err != nil {
		return fmt.Errorf("lock native library pins: %w", err)
	}
	if !locked {
		return ctx.Err()
	}
	lock, err := readLibraryLock(path)
	if err != nil && !errors.Is(err, os.ErrNotExist) {
		return err
	}
	if name == "pm" {
		lock.releaseManifest = manifest
	} else {
		if lock.Pins == nil {
			lock.Pins = make(map[string]releaseManifest)
		}
		lock.Pins[name] = manifest
	}
	pin, err := json.Marshal(lock)
	if err != nil {
		return err
	}
	return paths.WriteAtomic(path, pin, 0o600, paths.SyncFileAndParent)
}

func decodeReleaseManifest(data []byte) (releaseManifest, error) {
	var manifest releaseManifest
	if err := json.Unmarshal(data, &manifest); err != nil {
		return manifest, fmt.Errorf("parse native release manifest: %w", err)
	}
	return manifest, nil
}

func libraryRelease(manifest releaseManifest, name string, abiMajor uint16) (releaseLibrary, [sha256.Size]byte, error) {
	var digest [sha256.Size]byte
	if manifest.ABIMajor != abiMajor || len(manifest.Libraries) != 1 || manifest.Libraries[0].Name != name {
		return releaseLibrary{}, digest, fmt.Errorf("release manifest must pin one %s library with ABI major %d", name, abiMajor)
	}
	entry := manifest.Libraries[0]
	if _, err := semver.StrictNewVersion(entry.Version); err != nil {
		return releaseLibrary{}, digest, fmt.Errorf("invalid %s release manifest version %q: %w", name, entry.Version, err)
	}
	hash, err := hex.DecodeString(entry.SHA256[runtime.GOOS+"/"+runtime.GOARCH])
	if err != nil || len(hash) != len(digest) {
		return releaseLibrary{}, digest, fmt.Errorf("%s release manifest lacks a valid SHA-256 for %s/%s", name, runtime.GOOS, runtime.GOARCH)
	}
	copy(digest[:], hash)
	return entry, digest, nil
}

func releaseLibraryFilename(name string) string {
	suffix := ".so"
	switch runtime.GOOS {
	case "darwin":
		suffix = ".dylib"
	case "windows":
		suffix = ".dll"
	}
	return "libap_" + name + suffix
}

func upgradedLibraryPath(home, name, version string, digest [sha256.Size]byte) string {
	return filepath.Join(home, "agentpack-libs", name, version, hex.EncodeToString(digest[:]), releaseLibraryFilename(name))
}

func pinnedLibraryPath(name string, abiMajor uint16) (string, error) {
	home, err := paths.UserAgentpackHome()
	if err != nil {
		return "", err
	}
	lock, err := readLibraryLock(filepath.Join(home, "libs.lock"))
	if errors.Is(err, os.ErrNotExist) {
		return "", nil
	}
	if err != nil {
		return "", err
	}
	manifest, pinned := lock.Pins[name]
	if name == "pm" {
		manifest, pinned = lock.releaseManifest, len(lock.Libraries) != 0
	}
	if !pinned {
		return "", nil
	}
	entry, digest, err := libraryRelease(manifest, name, abiMajor)
	if err != nil {
		return "", err
	}
	path, err := filepath.Abs(upgradedLibraryPath(home, name, entry.Version, digest))
	if err != nil {
		return "", err
	}
	info, err := os.Stat(path)
	if err != nil {
		return "", err
	}
	if !info.Mode().IsRegular() {
		return "", fmt.Errorf("invalid %s library file", name)
	}
	return path, verifyLibraryHash(path, digest[:])
}
