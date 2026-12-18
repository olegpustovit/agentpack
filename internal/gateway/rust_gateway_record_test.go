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
	"slices"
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

// Capture both origins served by the Rust relay, as the live Go replay client read them.
func recordRelay(t *testing.T, client *http.Client, target *url.URL) {
	t.Helper()
	index, err := fetchStatePage(t.Context(), client, target, 0, nil)
	if err != nil {
		t.Fatal(err)
	}
	var pages []stateChangePage
	var clocks []int64
	normalizedSite := bytes.Repeat([]byte{0x51}, 16)
	for _, pos := range index.Positions {
		page, err := fetchStatePage(t.Context(), client, target, 0, pos.Origin)
		if err != nil {
			t.Fatal(err)
		}
		var selected []state.Change
		for _, change := range page.Changes {
			if change.Table == "sessions" && strings.Contains(string(change.PK), "replicated") ||
				change.Table == "agent_credentials" && strings.Contains(string(change.PK), "fixture") ||
				change.Table == "mesh_settings" && strings.Contains(string(change.PK), "from-rust") {
				selected = append(selected, change)
				clocks = append(clocks, change.ColVersion)
				if change.OwnerHLC != 0 {
					clocks = append(clocks, change.OwnerHLC)
				}
			}
		}
		if len(selected) == 0 {
			continue
		}
		normalizedOrigin := normalizedSite
		if !bytes.Equal(pos.Origin, index.SiteID) {
			normalizedOrigin = bytes.Repeat([]byte{0x42}, 16)
		}
		page.SiteID, page.Origin, page.Changes = normalizedSite, normalizedOrigin, selected
		pages = append(pages, page)
	}
	if len(pages) != 2 {
		t.Fatalf("expected two origins through the relay, got %d", len(pages))
	}
	slices.Sort(clocks)
	clocks = slices.Compact(clocks)
	stamp := func(value int64) int64 { return 1_750_000_000_000<<16 + int64(slices.Index(clocks, value)) }
	index.SiteID, index.Positions = normalizedSite, nil
	for i := range pages {
		page := &pages[i]
		index.Positions = append(index.Positions, state.OriginPosition{Origin: page.Origin, Seq: page.Next})
		for j := range page.Changes {
			change := &page.Changes[j]
			change.SiteID = page.Origin
			change.ColVersion = stamp(change.ColVersion)
			if change.OwnerHLC != 0 {
				change.OwnerHLC = stamp(change.OwnerHLC)
			}
		}
	}
	var tape []any
	for _, page := range pages {
		tape = append(tape, map[string]any{"origin": fmt.Sprintf("%x", page.Origin), "index": index, "page": page})
	}
	recordGoParity(t, "relay.json", tape)
}
