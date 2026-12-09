package network

import (
	"net/http"
	"net/http/httptest"
	"net/url"
	"slices"
	"sync"
	"testing"

	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state/statetest"
)

func TestCanonicalOriginFollowsGitHubRename(t *testing.T) {
	t.Setenv("AGENTPACK_HOME", t.TempDir())
	requests := 0
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		requests++
		switch r.URL.Path {
		case "/repos/oldowner/tool":
			w.Write([]byte(`{"full_name":"NewOwner/Tool"}`))
		default:
			http.NotFound(w, r)
		}
	}))
	defer server.Close()
	target, _ := url.Parse(server.URL)
	client := &http.Client{Transport: roundTripFunc(func(r *http.Request) (*http.Response, error) {
		r.URL.Scheme, r.URL.Host = target.Scheme, target.Host
		return http.DefaultTransport.RoundTrip(r)
	})}

	if got := CanonicalOrigin("github.com/oldowner/tool"); got != "github.com/oldowner/tool" {
		t.Fatalf("an unknown origin stays as it is until GitHub answers: %q", got)
	}
	CanonicalOrigin("github.com/private/gone")
	if !ResolvePendingOrigins(t.Context(), client) {
		t.Fatal("a renamed origin must report a change")
	}
	if got := CanonicalOrigin("github.com/oldowner/tool"); got != "github.com/newowner/tool" {
		t.Fatalf("CanonicalOrigin = %q", got)
	}
	if got := CanonicalOrigin("github.com/private/gone"); got != "github.com/private/gone" {
		t.Fatalf("a failed lookup keeps the origin: %q", got)
	}
	if ResolvePendingOrigins(t.Context(), client) || requests != 2 {
		t.Fatalf("answers and failures are not asked again right away: %d requests", requests)
	}
	originNames = sync.Map{}
	if got := CanonicalOrigin("github.com/oldowner/tool"); got != "github.com/newowner/tool" {
		t.Fatalf("another process reads the cached name: %q", got)
	}

	store := statetest.Open(t, t.TempDir())
	for _, row := range []session.SessionInfo{
		{ID: "own", Directory: "/a", ProjectOrigin: "github.com/oldowner/tool", ProjectKey: "github.com/oldowner/tool"},
		{ID: "peer", Directory: "/b", ProjectOrigin: "github.com/oldowner/tool", ProjectKey: "github.com/oldowner/tool"},
	} {
		if err := session.UpsertSession(t.Context(), store.DB, row); err != nil {
			t.Fatal(err)
		}
	}
	if _, err := store.DB.Exec("UPDATE sessions SET node_id='peer-node' WHERE id='peer'"); err != nil {
		t.Fatal(err)
	}
	if keys, err := store.OwnGitHubProjectKeys(t.Context()); err != nil || !slices.Equal(keys, []string{"github.com/oldowner/tool"}) {
		t.Fatalf("own keys = %v, %v", keys, err)
	}
	if _, err := store.RekeySessions(t.Context(), "github.com/oldowner/tool", "github.com/newowner/tool"); err != nil {
		t.Fatal(err)
	}
	var got []string
	rows, err := store.Reader.Query("SELECT id||'='||project_origin||' '||project_key FROM sessions ORDER BY id")
	if err != nil {
		t.Fatal(err)
	}
	defer rows.Close()
	for rows.Next() {
		var row string
		rows.Scan(&row)
		got = append(got, row)
	}
	if want := []string{"own=github.com/newowner/tool github.com/newowner/tool", "peer=github.com/oldowner/tool github.com/oldowner/tool"}; !slices.Equal(got, want) {
		t.Fatalf("only this node's sessions move: %v", got)
	}
}

type roundTripFunc func(*http.Request) (*http.Response, error)

func (f roundTripFunc) RoundTrip(r *http.Request) (*http.Response, error) { return f(r) }
