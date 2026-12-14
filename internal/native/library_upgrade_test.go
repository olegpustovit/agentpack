//go:build (linux || darwin || windows) && (amd64 || arm64)

package native

import (
	"crypto/sha256"
	"encoding/json"
	"fmt"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"testing"
)

func testIndependentUpgrades(t *testing.T, pmPath, harnessPath string) {
	t.Helper()
	home := t.TempDir()
	t.Setenv("AGENTPACK_HOME", home)
	lockPath := filepath.Join(home, "libs.lock")
	target := runtime.GOOS + "/" + runtime.GOARCH
	manifest := func(name, version string, bytes []byte) []byte {
		t.Helper()
		data, err := json.Marshal(releaseManifest{ABIMajor: 1, Libraries: []releaseLibrary{{
			Name: name, Version: version, SHA256: map[string]string{target: fmt.Sprintf("%x", sha256.Sum256(bytes))},
		}}})
		if err != nil {
			t.Fatal(err)
		}
		return data
	}
	pm, err := os.ReadFile(pmPath)
	if err != nil {
		t.Fatal(err)
	}
	harness, err := os.ReadFile(harnessPath)
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(lockPath, manifest("pm", "1.0.0", pm), 0600); err != nil {
		t.Fatal(err)
	}
	mux := http.NewServeMux()
	serve := func(name, version string, bytes []byte) {
		prefix := "/" + name + "/" + version + "/"
		pin := manifest(name, version, bytes)
		mux.HandleFunc(prefix+"release-manifest.json", func(w http.ResponseWriter, _ *http.Request) { _, _ = w.Write(pin) })
		filename := releaseLibraryFilename(name)
		suffix := filepath.Ext(filename)
		asset := strings.TrimSuffix(filename, suffix) + "-" + strings.ReplaceAll(target, "/", "_") + suffix
		mux.HandleFunc(prefix+asset, func(w http.ResponseWriter, _ *http.Request) { _, _ = w.Write(bytes) })
	}
	serve("pm", "2.0.0", pm)
	serve("harness_agy", "1.0.0", harness)
	serve("harness_agy", "1.0.1", harness)
	serve("harness_agy", "2.0.0", pm) // Matching SHA-256, incompatible exports.
	var db []byte
	if path := os.Getenv("AGENTPACK_TEST_DB_LIBRARY"); path != "" {
		db, err = os.ReadFile(path)
		if err != nil {
			t.Fatal(err)
		}
		serve("db", "1.0.0", db)
	}
	server := httptest.NewServer(mux)
	defer server.Close()
	upgrade := func(name, version string) error {
		return upgradeLibrary(t.Context(), server.Client(), server.URL+"/"+name+"/"+version+"/", home, name, version)
	}
	if err := upgrade("harness_agy", "1.0.0"); err != nil {
		t.Fatal(err)
	}
	checkPin := func(name, version string, bytes []byte) {
		t.Helper()
		want := upgradedLibraryPath(home, name, version, sha256.Sum256(bytes))
		if !FindInstalledLibrary(name, 1, func(path string) bool { return path == want && probeLibrary(path, name) == nil }) {
			t.Fatalf("discovery did not load active %s at %s", name, want)
		}
	}
	checkPin("harness_agy", "1.0.0", harness)
	readPM := func(version string) {
		t.Helper()
		data, err := os.ReadFile(lockPath)
		if err != nil {
			t.Fatal(err)
		}
		legacy, err := decodeReleaseManifest(data)
		if err != nil {
			t.Fatal(err)
		}
		entry, _, err := libraryRelease(legacy, "pm", 1)
		if err != nil || entry.Version != version {
			t.Fatalf("legacy PM reader got %q, %v; want %s", entry.Version, err, version)
		}
	}
	readPM("1.0.0")
	releases := map[string]string{"pm": "2.0.0", "harness_agy": "1.0.1"}
	if db != nil {
		releases["db"] = "1.0.0"
	}
	results := make(chan error, len(releases))
	for name, version := range releases {
		go func() { results <- upgrade(name, version) }()
	}
	for range releases {
		if err := <-results; err != nil {
			t.Error(err)
		}
	}
	readPM("2.0.0")
	checkPin("pm", "2.0.0", pm)
	checkPin("harness_agy", "1.0.1", harness)
	if db != nil {
		checkPin("db", "1.0.0", db)
	}
	if err := upgrade("harness_agy", "2.0.0"); err == nil || !strings.Contains(err.Error(), "ABI") {
		t.Fatalf("wrong-library upgrade error = %v", err)
	}
	checkPin("harness_agy", "1.0.1", harness)
}
