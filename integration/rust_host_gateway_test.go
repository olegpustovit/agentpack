package integration

import (
	"io"
	"net/http"
	"os"
	"path/filepath"
	"testing"
	"time"
)

func TestRustGatewayHeadersGoParity(t *testing.T) {
	host := rustHost(t)
	library := os.Getenv("AGENTPACK_RUST_DB")
	if library == "" {
		t.Skip("set AGENTPACK_RUST_DB to the real DB dylib")
	}
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	t.Setenv("AGENTPACK_PUBLIC_URL", "")
	root := t.TempDir()
	goHome, rustHome := filepath.Join(root, "go"), filepath.Join(root, "rust")
	seedLifecycleState(t, goHome, "headers-node")
	if err := os.Mkdir(rustHome, 0700); err != nil {
		t.Fatal(err)
	}
	copyParityFile(t, filepath.Join(goHome, "state.db"), filepath.Join(rustHome, "state.db"), 0600)
	goURL, rustURL := startBrowserParity(t, root, goHome, rustHome, host, library)
	client := &http.Client{Timeout: 2 * time.Second, Transport: &http.Transport{DisableCompression: true}}
	t.Cleanup(client.CloseIdleConnections)
	type response struct {
		code                                                          int
		csp, nosniff, referrer, cache, media, vary, etag, allow, body string
	}
	call := func(base, method, path, token, match string) response {
		t.Helper()
		req, err := http.NewRequestWithContext(t.Context(), method, base+path, nil)
		if err != nil {
			t.Fatal(err)
		}
		req.Header.Set("Origin", base)
		if token == "chat" {
			req.Header.Set("Authorization", "Bearer session-invalid.test")
		} else if token != "" {
			req.AddCookie(&http.Cookie{Name: "agentpack_session", Value: token})
		}
		if match != "" {
			req.Header.Set("If-None-Match", match)
		}
		res, err := client.Do(req)
		if err != nil {
			t.Fatal(err)
		}
		defer res.Body.Close()
		data, err := io.ReadAll(res.Body)
		if err != nil {
			t.Fatal(err)
		}
		h := res.Header.Get
		out := response{res.StatusCode, h("Content-Security-Policy"), h("X-Content-Type-Options"), h("Referrer-Policy"), h("Cache-Control"), h("Content-Type"), h("Vary"), h("ETag"), h("Allow"), string(data)}
		// Config and status include capabilities specific to each host.
		if path == "/api/config" || path == "/api/status" {
			out.body = ""
		}
		return out
	}
	compare := func(method, path, token, match string, code int) response {
		t.Helper()
		want, got := call(goURL, method, path, token, match), call(rustURL, method, path, token, match)
		if want.code != code || got != want {
			t.Errorf("%s %s expected %d\nGo   %+v\nRust %+v", method, path, code, want, got)
		}
		return got
	}
	compare("POST", "/", "", "", 405)
	compare("GET", "/api/unknown", "", "", 401)
	compare("GET", "/api/unknown", "chat", "", 401)
	compare("PATCH", "/api/agents/defaults", "owner", "", 404)
	compare("PUT", "/api/agents/defaults", "member", "", 403)
	for _, path := range []string{"/api/", "/api/unknown", "/api/unknown/nested"} {
		compare("GET", path, "owner", "", 404)
		compare("POST", path, "owner", "", 404)
	}
	for _, path := range []string{"/healthz", "/api/config", "/api/status", "/api/agents/defaults?stream=1"} {
		compare("GET", path, "owner", "*", 200)
	}
	for _, path := range []string{"/api/agents/defaults", "/api/sessions?history=1", "/api/crew/threads"} {
		result := compare("GET", path, "owner", "", 200)
		if result.etag == "" {
			t.Fatalf("missing ETag for %s", path)
		}
		compare("HEAD", path, "owner", "", 200)
		compare("GET", path, "owner", "\"stale\", W/"+result.etag, 304)
		compare("HEAD", path, "owner", result.etag, 304)
	}
}
