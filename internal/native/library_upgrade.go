//go:build (linux || darwin || windows) && (amd64 || arm64)

package native

import (
	"context"
	"crypto/sha256"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"time"
	"unsafe"

	"github.com/ebitengine/purego"

	"github.com/Masterminds/semver/v3"
	"github.com/olegpustovit/agentpack/internal/paths"
)

const libraryReleases = "https://github.com/olegpustovit/agentpack/releases/download/"

// UpgradeLibrary activates a verified optional library for subsequent processes.
func UpgradeLibrary(ctx context.Context, name, version string) error {
	component := name
	switch {
	case name == "pm", name == "db", name == "secrets", name == "codemode":
	default:
		agent, ok := strings.CutPrefix(name, "harness_")
		if !ok || agent == "" || strings.Trim(agent, "abcdefghijklmnopqrstuvwxyz0123456789") != "" {
			return fmt.Errorf("unknown native library %q", name)
		}
		component = "harness/" + agent
	}
	if _, err := semver.StrictNewVersion(version); err != nil {
		return fmt.Errorf("invalid %s release version %q: %w", name, version, err)
	}
	if runtime.GOOS == "windows" && runtime.GOARCH != "amd64" {
		return fmt.Errorf("native %s releases are unavailable for %s/%s", name, runtime.GOOS, runtime.GOARCH)
	}
	home, err := paths.UserAgentpackHome()
	if err != nil {
		return err
	}
	client := &http.Client{Timeout: 45 * time.Second}
	return upgradeLibrary(ctx, client, libraryReleases+url.PathEscape("lib/"+component+"/v"+version)+"/", home, name, version)
}

func upgradeLibrary(ctx context.Context, client *http.Client, release, home, name, version string) error {
	pin, err := fetchLibraryAsset(ctx, client, release+"release-manifest.json", 64<<10)
	if err != nil {
		return err
	}
	manifest, err := decodeReleaseManifest(pin)
	if err != nil {
		return err
	}
	entry, want, err := libraryRelease(manifest, name, 1)
	if err != nil {
		return err
	}
	if entry.Version != version {
		return fmt.Errorf("%s release manifest pins %s, want %s", name, entry.Version, version)
	}
	filename := releaseLibraryFilename(name)
	suffix := filepath.Ext(filename)
	library, err := fetchLibraryAsset(ctx, client, release+strings.TrimSuffix(filename, suffix)+"-"+runtime.GOOS+"_"+runtime.GOARCH+suffix, 32<<20)
	if err != nil {
		return err
	}
	if sha256.Sum256(library) != want {
		return fmt.Errorf("%s release %s library SHA-256 mismatch", name, version)
	}
	home, err = filepath.Abs(home)
	if err != nil {
		return err
	}
	destination := upgradedLibraryPath(home, name, entry.Version, want)
	parent := filepath.Dir(filepath.Dir(destination))
	if err := os.MkdirAll(parent, 0o755); err != nil {
		return err
	}
	temporary, err := os.MkdirTemp(parent, ".library-")
	if err != nil {
		return err
	}
	defer os.RemoveAll(temporary)
	staged := filepath.Join(temporary, filename)
	if err := paths.WriteAtomic(staged, library, 0o755, paths.SyncFileAndParent); err != nil {
		return err
	}
	if err := probeLibrary(staged, name); err != nil {
		return fmt.Errorf("check %s release %s ABI: %w", name, version, err)
	}
	if err := paths.RenameDurable(temporary, filepath.Dir(destination), false); err != nil {
		// Someone may already have published this immutable version and digest.
		if verifyLibraryHash(destination, want[:]) != nil {
			return err
		}
	}
	return activateLibrary(ctx, home, name, manifest)
}

func fetchLibraryAsset(ctx context.Context, client *http.Client, url string, limit int64) ([]byte, error) {
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, url, nil)
	if err != nil {
		return nil, err
	}
	response, err := client.Do(req)
	if err != nil {
		return nil, fmt.Errorf("download native release asset: %w", err)
	}
	defer response.Body.Close()
	if response.StatusCode != http.StatusOK {
		return nil, fmt.Errorf("download native release asset %s: %s", filepath.Base(req.URL.Path), response.Status)
	}
	data, err := io.ReadAll(io.LimitReader(response.Body, limit+1))
	if err != nil {
		return nil, fmt.Errorf("read native release asset: %w", err)
	}
	if int64(len(data)) > limit {
		return nil, fmt.Errorf("native release asset exceeds %d bytes", limit)
	}
	return data, nil
}

func probeLibrary(path, name string) error {
	if name == "codemode" {
		_, unload, err := loadCodeMode(path)
		if err == nil {
			unload()
		}
		return err
	}
	if name == "pm" {
		pm, err := loadPM(path)
		if err == nil {
			pm.unload()
		}
		return err
	}
	lookup, unload, err := openLibrary(path)
	if err != nil {
		return err
	}
	defer unload()
	prefix := "libap_" + name + "_"
	if name == "db" {
		if _, err := lookup("ap_db_abi"); err == nil {
			prefix = "ap_db_"
		}
		if _, err := lookup(prefix + "cancel"); err != nil {
			return err
		}
	}
	abiAddr, err := lookup(prefix + "abi")
	if err != nil {
		return err
	}
	var abi func(*abiInfo) int32
	purego.RegisterFunc(&abi, abiAddr)
	info := abiInfo{size: uint32(unsafe.Sizeof(abiInfo{}))}
	if abi(&info) != pmOK || info.major != 1 || info.size != uint32(unsafe.Sizeof(info)) ||
		((name == "db" || name == "secrets") && info.caps&1 == 0) {
		return fmt.Errorf("incompatible libap_%s ABI", name)
	}
	for _, symbol := range []string{"call", "free"} {
		if _, err := lookup(prefix + symbol); err != nil {
			return err
		}
	}
	openAddr, err := lookup(prefix + "open")
	if err != nil {
		return err
	}
	closeAddr, err := lookup(prefix + "close")
	if err != nil {
		return err
	}
	var open func(*uintptr) int32
	var closeHandle func(uintptr)
	purego.RegisterFunc(&open, openAddr)
	purego.RegisterFunc(&closeHandle, closeAddr)
	var handle uintptr
	if status := open(&handle); status != pmOK || handle == 0 {
		return fmt.Errorf("open libap_%s: status %d", name, status)
	}
	closeHandle(handle)
	return nil
}
