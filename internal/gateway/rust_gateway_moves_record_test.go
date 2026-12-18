//go:build darwin || linux

package gateway

import (
	"archive/tar"
	"bytes"
	"io/fs"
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
	finished     chan struct{}
}

func (tape *moveTape) peer(t *testing.T) func(http.ResponseWriter, *http.Request, http.Handler) {
	recording := os.Getenv("AGENTPACK_RECORD_PARITY") != ""
	tape.finished = make(chan struct{}, 1)
	return func(w http.ResponseWriter, r *http.Request, target http.Handler) {
		if !strings.HasPrefix(r.URL.Path, "/api/mesh/moves") {
			target.ServeHTTP(w, r)
			return
		}
		if recording {
			x := observeGoPeer(w, r, target)
			tape.mu.Lock()
			tape.toGo = append(tape.toGo, x)
			tape.mu.Unlock()
		} else {
			target.ServeHTTP(w, r)
		}
		if strings.HasSuffix(r.URL.Path, "/ready") || strings.HasSuffix(r.URL.Path, "/failed") {
			select {
			case tape.finished <- struct{}{}:
			default:
			}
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

func (tape *moveTape) record(t *testing.T, row session.SessionInfo, codes []string, source string, aliases ...string) {
	t.Helper()
	if os.Getenv("AGENTPACK_RECORD_PARITY") == "" {
		return
	}
	tape.mu.Lock()
	defer tape.mu.Unlock()
	var mappings []string
	if row.WorktreeOf != "" {
		mappings = append(mappings, row.Directory, "$DESTINATION", row.WorktreeOf, "$WORKTREE", row.FolderID, "$FOLDER")
	}
	mappings = append(mappings, source, "$CHECKOUT")
	normalize := strings.NewReplacer(append(mappings, aliases...)...)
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

// Save Git's own small repository fixture so replay need not start three Git subprocesses just to seed it.
func recordMoveCheckout(t *testing.T, root string) {
	t.Helper()
	if os.Getenv("AGENTPACK_RECORD_PARITY") == "" {
		return
	}
	var snapshot bytes.Buffer
	archive := tar.NewWriter(&snapshot)
	err := filepath.WalkDir(root, func(path string, entry fs.DirEntry, err error) error {
		if err != nil {
			return err
		}
		name, err := filepath.Rel(root, path)
		if err != nil {
			return err
		}
		name = filepath.ToSlash(name)
		if entry.IsDir() {
			if name == ".git/hooks" || name == ".git/logs" || name == ".git/info" {
				return fs.SkipDir
			}
			if name == "." {
				return nil
			}
			return archive.WriteHeader(&tar.Header{Name: name, Typeflag: tar.TypeDir, Mode: 0700, ModTime: time.Unix(0, 0)})
		}
		data, err := os.ReadFile(path)
		if err != nil {
			return err
		}
		if err := archive.WriteHeader(&tar.Header{Name: name, Mode: 0600, Size: int64(len(data)), ModTime: time.Unix(0, 0)}); err != nil {
			return err
		}
		_, err = archive.Write(data)
		return err
	})
	if err != nil {
		t.Fatal(err)
	}
	if err := archive.Close(); err != nil {
		t.Fatal(err)
	}
	recordGoParity(t, "checkout.json", [][]byte{snapshot.Bytes()})
}
