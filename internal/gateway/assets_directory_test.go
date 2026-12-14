package gateway

import (
	"encoding/json"
	"io/fs"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"testing"
)

func TestWebAssetsDirectoryAndEmbeddedFallback(t *testing.T) {
	write := func(dir, name, body string) {
		t.Helper()
		file := filepath.Join(dir, name)
		if err := os.MkdirAll(filepath.Dir(file), 0755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(file, []byte(body), 0644); err != nil {
			t.Fatal(err)
		}
	}
	checkResponse := func(handler http.Handler, path string, status int, body string) {
		t.Helper()
		w := httptest.NewRecorder()
		handler.ServeHTTP(w, httptest.NewRequest(http.MethodGet, path, nil))
		if w.Code != status || w.Body.String() != body {
			t.Fatalf("%s: got %d %q, want %d %q", path, w.Code, w.Body.String(), status, body)
		}
	}
	check := func(handler http.Handler, path, body string) {
		t.Helper()
		checkResponse(handler, path, http.StatusOK, body)
	}
	base := t.TempDir()
	bin := filepath.Join(base, "bin")
	exe := filepath.Join(bin, "ap")
	bundle := filepath.Join(base, "ui", "abcd1234")
	override := filepath.Join(base, "override")
	overrideIndex := `<script src="/assets/index-mounted.js"></script>`
	write(bin, "ap", "")
	write(bundle, "index.html", "packaged build")
	write(override, "index.html", overrideIndex)
	write(override, "assets/index-mounted.js", "console.log(1)")

	open := func(exe string) webAssetHandler {
		t.Helper()
		var files fs.FS
		if build := selectUIBuild(exe); build != nil {
			t.Cleanup(func() { _ = build.Close() })
			files = build.FS()
		} else {
			files = embeddedUI
		}
		return webAssetHandler{Handler: webAssets(files), files: files}
	}

	t.Setenv("AGENTPACK_UI", override)
	check(open(exe), "/", overrideIndex)
	handler := open(exe)
	check(handler, "/sessions/local/chat", overrideIndex)
	check(handler, "/assets/index-mounted.js", "console.log(1)")

	g := Gateway{options: GatewayOptions{Assets: handler}}
	mux := http.NewServeMux()
	g.registerConfig(mux)
	w := httptest.NewRecorder()
	mux.ServeHTTP(w, httptest.NewRequest(http.MethodGet, "/api/config", nil))
	var config struct {
		BuildID string `json:"ui_build_id"`
	}
	if err := json.Unmarshal(w.Body.Bytes(), &config); err != nil || w.Code != http.StatusOK || config.BuildID != "mounted" {
		t.Fatalf("/api/config: got %d %q, want build ID mounted", w.Code, w.Body.String())
	}

	t.Setenv("AGENTPACK_UI", "")
	check(open(exe), "/", "packaged build")
	adjacent := filepath.Join(bin, "ui", "adjacent")
	write(adjacent, "index.html", "adjacent build")
	check(open(exe), "/", "adjacent build")
	digest := strings.Repeat("a", 64)
	write(filepath.Join(bin, "ui", digest), "index.html", "selected build")
	write(bin, "ui.current", digest+"\n")
	check(open(exe), "/", "selected build")
	if runtime.GOOS != "windows" {
		alias := filepath.Join(t.TempDir(), "ap")
		if err := os.Symlink(exe, alias); err != nil {
			t.Fatal(err)
		}
		check(open(alias), "/", "selected build")
	}
	write(bin, "ui.current", "../override\n")
	check(open(exe), "/", "packaged build")
	if err := os.Remove(filepath.Join(adjacent, "index.html")); err != nil {
		t.Fatal(err)
	}
	fallbackStatus, fallbackBody := http.StatusServiceUnavailable, "Agentpack UI bundle is unavailable\n"
	if embeddedUI != nil {
		embedded, err := fs.ReadFile(embeddedUI, "index.html")
		if err != nil {
			embedded, err = fs.ReadFile(embeddedUI, "placeholder.html")
			if err != nil {
				t.Fatal(err)
			}
		}
		fallbackStatus, fallbackBody = http.StatusOK, string(embedded)
	}
	otherBundle := filepath.Join(base, "ui", "efgh5678")
	write(otherBundle, "index.html", "another packaged build")
	checkResponse(open(exe), "/", fallbackStatus, fallbackBody)
	for _, dir := range []string{bundle, otherBundle} {
		if err := os.Remove(filepath.Join(dir, "index.html")); err != nil {
			t.Fatal(err)
		}
	}
	checkResponse(open(exe), "/", fallbackStatus, fallbackBody)
}
