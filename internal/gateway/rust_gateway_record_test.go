//go:build darwin || linux

package gateway

import (
	"bytes"
	"encoding/json"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"testing"
)

// Record only selected observations from synthetic gateway fixtures.
func recordGoParity(t *testing.T, name string, value any) {
	t.Helper()
	root := os.Getenv("AGENTPACK_RECORD_PARITY")
	if root == "" {
		return
	}
	if !filepath.IsAbs(root) {
		t.Fatal("AGENTPACK_RECORD_PARITY must be an absolute path")
	}
	dir := filepath.Join(root, filepath.FromSlash(t.Name()))
	if err := os.MkdirAll(dir, 0700); err != nil {
		t.Fatal(err)
	}
	data, err := json.MarshalIndent(value, "", "  ")
	if err == nil {
		err = os.WriteFile(filepath.Join(dir, name), append(data, '\n'), 0600)
	}
	if err != nil {
		t.Fatal(err)
	}
}

// Capture a buffered request at the peer boundary. Call only for synthetic routes under test.
type goPeerExchange struct {
	Method  string            `json:"method"`
	Path    string            `json:"path"`
	Request map[string]string `json:"request"`
	Input   string            `json:"input"`
	Status  int               `json:"status"`
	Body    string            `json:"body"`
}

func observeGoPeer(w http.ResponseWriter, r *http.Request, next http.Handler) goPeerExchange {
	var input []byte
	if r.Body != nil {
		input, _ = io.ReadAll(r.Body)
		r.Body = io.NopCloser(bytes.NewReader(input))
	}
	capture := httptest.NewRecorder()
	next.ServeHTTP(capture, r)
	for key, values := range capture.Header() {
		w.Header()[key] = values
	}
	w.WriteHeader(capture.Code)
	_, _ = w.Write(capture.Body.Bytes())
	x := goPeerExchange{Method: r.Method, Path: r.URL.RequestURI(), Request: map[string]string{}, Input: string(input), Status: capture.Code, Body: capture.Body.String()}
	for _, key := range []string{"X-Agentpack-User", "X-Agentpack-Incarnation", "X-Agentpack-Browser"} {
		if value := r.Header.Get(key); value != "" {
			x.Request[key] = value
		}
	}
	return x
}
