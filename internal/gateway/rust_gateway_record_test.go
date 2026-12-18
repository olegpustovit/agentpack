//go:build darwin || linux

package gateway

import (
	"bytes"
	"encoding/base64"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"net/http/httptest"
	"net/url"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/olegpustovit/agentpack/internal/state"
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
	BodyB64 string            `json:"body_b64,omitempty"`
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
	if strings.HasSuffix(r.URL.Path, "/bundle") && x.Status == http.StatusOK {
		x.BodyB64 = base64.StdEncoding.EncodeToString(capture.Body.Bytes())
		x.Body = ""
	}
	return x
}

// Capture the Go wire format for the test's synthetic changes, excluding gateway setup rows.
// A fixed site and relative clocks make the selected page reproducible.
func recordOrigin(t *testing.T, g *Gateway, name string, keep func(state.Change) bool) {
	t.Helper()
	if os.Getenv("AGENTPACK_RECORD_PARITY") == "" {
		return
	}
	peer := syncPeerServer(t, g, "rust-node")
	target, err := url.Parse(peer.URL)
	if err != nil {
		t.Fatal(err)
	}
	origin, err := g.store.SiteID(t.Context())
	if err != nil {
		t.Fatal(err)
	}
	page, err := fetchStatePage(t.Context(), peer.Client(), target, 0, origin)
	if err != nil {
		t.Fatal(err)
	}
	site := bytes.Repeat([]byte{0x42}, 16)
	page.SiteID, page.Origin = site, site
	var first int64
	var changes []state.Change
	for _, c := range page.Changes {
		if !keep(c) {
			continue
		}
		if first == 0 {
			first = c.ColVersion
		}
		const base = 1_750_000_000_000 << 16
		c.SiteID = site
		c.ColVersion = base + c.ColVersion - first
		if c.OwnerHLC != 0 {
			c.OwnerHLC = base + c.OwnerHLC - first
		}
		changes = append(changes, c)
	}
	if len(changes) == 0 {
		t.Fatal("Go origin recording has no selected changes")
	}
	page.Changes = changes
	index := stateChangePage{Schema: page.Schema, SiteID: site, Positions: []state.OriginPosition{{Origin: site, Seq: page.Next}}}
	recordGoParity(t, name, []any{map[string]any{"origin": fmt.Sprintf("%x", site), "index": index, "page": page}})
}
