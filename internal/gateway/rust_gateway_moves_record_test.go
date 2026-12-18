//go:build darwin || linux

package gateway

import (
	"net/http"
	"net/http/httptest"
	"net/http/httputil"
	"net/url"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/session"
)

type moveTape struct {
	mu           sync.Mutex
	toGo, toRust []goPeerExchange
	ready        chan struct{}
}

func (tape *moveTape) peer(t *testing.T) func(http.ResponseWriter, *http.Request, http.Handler) {
	if os.Getenv("AGENTPACK_RECORD_PARITY") == "" {
		return nil
	}
	tape.ready = make(chan struct{}, 1)
	return func(w http.ResponseWriter, r *http.Request, target http.Handler) {
		if !strings.HasPrefix(r.URL.Path, "/api/mesh/moves") {
			target.ServeHTTP(w, r)
			return
		}
		x := observeGoPeer(w, r, target)
		tape.mu.Lock()
		tape.toGo = append(tape.toGo, x)
		tape.mu.Unlock()
		if strings.HasSuffix(r.URL.Path, "/ready") {
			tape.ready <- struct{}{}
		}
	}
}

func (tape *moveTape) proxy(t *testing.T, target *url.URL) *url.URL {
	t.Helper()
	if os.Getenv("AGENTPACK_RECORD_PARITY") == "" {
		return target
	}
	forward := &httputil.ReverseProxy{Rewrite: func(r *httputil.ProxyRequest) { r.SetURL(target) }}
	peer := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		x := observeGoPeer(w, r, forward)
		tape.mu.Lock()
		tape.toRust = append(tape.toRust, x)
		tape.mu.Unlock()
	}))
	t.Cleanup(peer.Close)
	address, err := url.Parse(peer.URL)
	if err != nil {
		t.Fatal(err)
	}
	return address
}

func (tape *moveTape) record(t *testing.T, row session.SessionInfo, codes []string, source string) {
	t.Helper()
	if os.Getenv("AGENTPACK_RECORD_PARITY") == "" {
		return
	}
	if row.NodeID == "rust-node" && row.WorktreeOf != "" {
		select {
		case <-tape.ready:
		case <-time.After(time.Second):
			t.Fatal("destination did not acknowledge the Go offer")
		}
	}
	tape.mu.Lock()
	defer tape.mu.Unlock()
	var mappings []string
	if row.WorktreeOf != "" {
		mappings = append(mappings, row.Directory, "$DESTINATION", row.WorktreeOf, "$WORKTREE", row.FolderID, "$FOLDER")
	}
	mappings = append(mappings, source, "$CHECKOUT")
	normalize := strings.NewReplacer(mappings...)
	for _, exchanges := range [][]goPeerExchange{tape.toGo, tape.toRust} {
		for i := range exchanges {
			exchanges[i].Input = normalize.Replace(exchanges[i].Input)
			exchanges[i].Body = normalize.Replace(exchanges[i].Body)
		}
	}
	recordGoParity(t, "to-go.json", tape.toGo)
	recordGoParity(t, "to-rust.json", tape.toRust)
	files := map[string]string{}
	for _, filename := range []string{"pending", ".env"} {
		value, err := os.ReadFile(filepath.Join(row.Directory, filename))
		if err != nil {
			t.Fatal(err)
		}
		files[filename] = string(value)
	}
	recordGoParity(t, "state.json", []any{map[string]any{"node": row.NodeID, "agent_session_id": row.AgentSessionID, "moved": row.WorktreeOf != "", "notices": codes, "files": files}})
}
