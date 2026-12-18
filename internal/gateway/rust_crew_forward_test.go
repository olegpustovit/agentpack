//go:build darwin || linux

package gateway

import (
	"io"
	"net/http"
	"os"
	"strings"
	"sync"
	"testing"
	"time"
)

// TestRustCrewForwardGoParity writes, through the Rust gateway, to a Crew thread the Go
// gateway owns: the Rust gateway forwards the write over the mesh and Go applies it.
func TestRustCrewForwardGoParity(t *testing.T) {
	seed := func(g *Gateway) {
		t.Helper()
		for _, query := range []string{
			`INSERT INTO crew_agents(id,account,spec) VALUES('lead','mesh-owner','{"retired_at":0,"rev":1}')`,
			`INSERT INTO crew_threads(id,account,created_at,node_id,spec) VALUES('mesh-thread','mesh-owner',1700000000000,'go-node','{"lead":"lead","title":"before","archived_at":0,"rev":1}')`,
			`INSERT INTO crew_members(thread_id,agent_id,account,spec) VALUES('mesh-thread','lead','mesh-owner','{"active":true,"joined_seq":1,"rev":1}')`,
		} {
			if _, err := g.store.DB.Exec(query); err != nil {
				t.Fatal(err)
			}
		}
	}
	const route = "/api/crew/threads/mesh-thread"
	var exchanges []goPeerExchange
	var mu sync.Mutex
	goNode, rustNode, _, base, _ := rustMeshPairObserved(t, false, func(w http.ResponseWriter, r *http.Request, next http.Handler) {
		if r.URL.Path != route || os.Getenv("AGENTPACK_RECORD_PARITY") == "" {
			next.ServeHTTP(w, r)
			return
		}
		x := observeGoPeer(w, r, next)
		mu.Lock()
		exchanges = append(exchanges, x)
		mu.Unlock()
	}, func(rust *Gateway) { seed(rust) })
	seed(goNode)
	client := &http.Client{Timeout: 4 * time.Second}
	t.Cleanup(client.CloseIdleConnections)
	write := func(body string) (int, string) {
		t.Helper()
		request, err := http.NewRequestWithContext(t.Context(), http.MethodPatch, base+route, strings.NewReader(body))
		if err != nil {
			t.Fatal(err)
		}
		request.AddCookie(&http.Cookie{Name: "agentpack_session", Value: "viewer"})
		request.Header.Set("Origin", base)
		response, err := client.Do(request)
		if err != nil {
			t.Fatal(err)
		}
		defer response.Body.Close()
		data, err := io.ReadAll(response.Body)
		if err != nil {
			t.Fatal(err)
		}
		return response.StatusCode, string(data)
	}
	if status, body := write(`{"rev":1,"title":"forwarded <write>"}`); status != 200 || !strings.Contains(body, `"title":"forwarded \u003cwrite\u003e"`) || !strings.Contains(body, `"rev":2`) {
		t.Fatalf("forwarded write = %d %s", status, body)
	}
	title := func(g *Gateway) string {
		t.Helper()
		var title string
		if err := g.store.Reader.QueryRow("SELECT json_extract(spec,'$.title') FROM crew_threads WHERE id='mesh-thread'").Scan(&title); err != nil {
			t.Fatal(err)
		}
		return title
	}
	if got := title(goNode); got != "forwarded <write>" {
		t.Fatalf("the owning Go gateway did not apply the write: %q", got)
	}
	if got := title(rustNode); got != "before" {
		t.Fatalf("the Rust gateway wrote a thread it does not own: %q", got)
	}
	// The owner's own refusal comes back unchanged.
	if status, body := write(`{"rev":1,"title":"stale"}`); status != 409 || body != "{\"error\":\"conflict\"}\n" {
		t.Fatalf("forwarded stale write = %d %s", status, body)
	}
	mu.Lock()
	defer mu.Unlock()
	recordGoParity(t, "peer.json", exchanges)
	recordGoParity(t, "state.json", []string{title(goNode), title(rustNode)})
}
