//go:build (linux || darwin || windows) && (amd64 || arm64)

package native

import (
	"context"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"time"

	"github.com/Masterminds/semver/v3"
	"github.com/olegpustovit/agentpack/internal/paths"
)

const pmReleases = "https://github.com/olegpustovit/agentpack/releases/download/"

// UpgradePM activates a verified PM release for subsequent processes.
func UpgradePM(ctx context.Context, version string) error {
	if _, err := semver.StrictNewVersion(version); err != nil {
		return fmt.Errorf("invalid PM release version %q: %w", version, err)
	}
	if runtime.GOOS == "windows" && runtime.GOARCH != "amd64" {
		return fmt.Errorf("native PM releases are unavailable for %s/%s", runtime.GOOS, runtime.GOARCH)
	}
	home, err := paths.UserAgentpackHome()
	if err != nil {
		return err
	}
	client := &http.Client{Timeout: 45 * time.Second}
	return upgradePM(ctx, client, pmReleases+url.PathEscape("lib/pm/v"+version)+"/", home, version)
}

func upgradePM(ctx context.Context, client *http.Client, release, home, version string) error {
	pin, err := fetchPMAsset(ctx, client, release+"release-manifest.json", 64<<10)
	if err != nil {
		return err
	}
	entry, want, err := pmRelease(pin)
	if err != nil {
		return err
	}
	if entry.Version != version {
		return fmt.Errorf("PM release manifest pins %s, want %s", entry.Version, version)
	}
	name := pmLibraryName()
	suffix := filepath.Ext(name)
	library, err := fetchPMAsset(ctx, client, release+strings.TrimSuffix(name, suffix)+"-"+runtime.GOOS+"_"+runtime.GOARCH+suffix, 32<<20)
	if err != nil {
		return err
	}
	if sha256.Sum256(library) != want {
		return fmt.Errorf("PM release %s library SHA-256 mismatch", version)
	}
	home, err = filepath.Abs(home)
	if err != nil {
		return err
	}
	destination := upgradedPMPath(home, entry.Version, want)
	parent := filepath.Dir(filepath.Dir(destination))
	if err := os.MkdirAll(parent, 0o755); err != nil {
		return err
	}
	temporary, err := os.MkdirTemp(parent, ".pm-")
	if err != nil {
		return err
	}
	defer os.RemoveAll(temporary)
	staged := filepath.Join(temporary, name)
	if err := paths.WriteAtomic(staged, library, 0o755, paths.SyncFileAndParent); err != nil {
		return err
	}
	pm, err := loadPM(staged)
	if err != nil {
		return fmt.Errorf("check PM release %s ABI: %w", version, err)
	}
	pm.unload()
	if err := paths.RenameDurable(temporary, filepath.Dir(destination), false); err != nil {
		// Someone may already have published this immutable version and digest.
		if verifyLibraryHash(destination, want[:]) != nil {
			return err
		}
	}
	return paths.WriteAtomic(filepath.Join(home, "libs.lock"), pin, 0o600, paths.SyncFileAndParent)
}

func fetchPMAsset(ctx context.Context, client *http.Client, url string, limit int64) ([]byte, error) {
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, url, nil)
	if err != nil {
		return nil, err
	}
	response, err := client.Do(req)
	if err != nil {
		return nil, fmt.Errorf("download PM release asset: %w", err)
	}
	defer response.Body.Close()
	if response.StatusCode != http.StatusOK {
		return nil, fmt.Errorf("download PM release asset %s: %s", filepath.Base(req.URL.Path), response.Status)
	}
	data, err := io.ReadAll(io.LimitReader(response.Body, limit+1))
	if err != nil {
		return nil, fmt.Errorf("read PM release asset: %w", err)
	}
	if int64(len(data)) > limit {
		return nil, fmt.Errorf("PM release asset exceeds %d bytes", limit)
	}
	return data, nil
}

func pmRelease(pin []byte) (releaseLibrary, [sha256.Size]byte, error) {
	var manifest releaseManifest
	var digest [sha256.Size]byte
	if err := json.Unmarshal(pin, &manifest); err != nil {
		return releaseLibrary{}, digest, fmt.Errorf("parse PM release manifest: %w", err)
	}
	if manifest.ABIMajor != pmABIMajor || len(manifest.Libraries) != 1 || manifest.Libraries[0].Name != "pm" {
		return releaseLibrary{}, digest, fmt.Errorf("PM release manifest must pin one PM library with ABI major %d", pmABIMajor)
	}
	entry := manifest.Libraries[0]
	if _, err := semver.StrictNewVersion(entry.Version); err != nil {
		return releaseLibrary{}, digest, fmt.Errorf("invalid PM release manifest version %q: %w", entry.Version, err)
	}
	hash, err := hex.DecodeString(entry.SHA256[runtime.GOOS+"/"+runtime.GOARCH])
	if err != nil || len(hash) != len(digest) {
		return releaseLibrary{}, digest, fmt.Errorf("PM release manifest lacks a valid SHA-256 for %s/%s", runtime.GOOS, runtime.GOARCH)
	}
	return entry, [sha256.Size]byte(hash), nil
}

func upgradedPMPath(home, version string, digest [sha256.Size]byte) string {
	return filepath.Join(home, "agentpack-libs", "pm", version, hex.EncodeToString(digest[:]), pmLibraryName())
}

func findUpgradedPM() *pmLibrary {
	home, err := paths.UserAgentpackHome()
	if err != nil {
		return nil
	}
	pin, err := os.ReadFile(filepath.Join(home, "libs.lock"))
	if err != nil {
		return nil
	}
	entry, digest, err := pmRelease(pin)
	if err != nil {
		return nil
	}
	path, err := filepath.Abs(upgradedPMPath(home, entry.Version, digest))
	if err != nil || verifyLibraryHash(path, digest[:]) != nil {
		return nil
	}
	pm, _ := loadPM(path)
	return pm
}
