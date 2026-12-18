//go:build darwin || linux

package gateway

import (
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"net/http/httptest"
	"reflect"
	"strings"
	"sync"
	"sync/atomic"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/native"
	"github.com/olegpustovit/agentpack/internal/state"
)

func TestRustGitHubDiscoveryGoParity(t *testing.T) {
	const token = "fixture-github-discovery-token"
	var orgs, repos atomic.Int32
	fixture := http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Header.Get("Authorization") != "Bearer "+token {
			t.Error("GitHub fixture did not receive the selected identity")
			http.Error(w, "unauthorized", 401)
			return
		}
		w.Header().Set("Content-Type", "application/json")
		switch r.URL.Path {
		case "/user":
			fmt.Fprint(w, `{"login":"octo"}`)
		case "/user/orgs":
			orgs.Add(1)
			fmt.Fprint(w, `[{"login":"ACME"},{"login":"octo"}]`)
		case "/user/repos":
			repos.Add(1)
			if r.URL.Query().Get("page") == "1" {
				w.Header().Set("Link", `<https://irrelevant.invalid/page>; rel="next"`)
				fmt.Fprint(w, `[{"owner":{"login":"octo"},"name":"alpha","private":true,"default_branch":"dev","clone_url":"https://github.com/octo/alpha.git","pushed_at":"2026-01-02T03:04:05Z"}]`)
			} else {
				fmt.Fprint(w, `[{"owner":{"login":"ACME"},"name":"beta","private":false,"default_branch":"main","clone_url":"https://github.com/ACME/beta.git","pushed_at":null}]`)
			}
		case "/repos/octo/alpha":
			fmt.Fprint(w, `{"default_branch":"dev"}`)
		case "/repos/octo/alpha/branches":
			fmt.Fprint(w, `[{"name":"main"},{"name":"dev"},{"name":"release/1"},{"name":"dev"}]`)
		default:
			w.WriteHeader(404)
			fmt.Fprintf(w, `{"message":"access denied (%s)"}`, token)
		}
	})
	upstream := httptest.NewServer(fixture)
	t.Cleanup(upstream.Close)
	type githubExchange struct {
		goPeerExchange
		Link string `json:"link,omitempty"`
	}
	var exchanges []githubExchange
	var exchangesMu sync.Mutex
	goUpstream := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		item := observeGoPeer(w, r, fixture)
		item.Body = strings.ReplaceAll(item.Body, token, "$TOKEN")
		exchangesMu.Lock()
		exchanges = append(exchanges, githubExchange{item, w.Header().Get("Link")})
		exchangesMu.Unlock()
	}))
	t.Cleanup(goUpstream.Close)
	t.Setenv("AGENTPACK_GITHUB_API_URL", upstream.URL)
	seed := func(g *Gateway) {
		creds := g.store.Credentials()
		for _, row := range []state.GitIdentity{
			{ID: "octo", Account: testBrowserEmail, Name: "Octo", Email: "octo@example.invalid", Secret: native.GitIdentitySecret{GHToken: native.NewGitHubToken(token)}},
			{ID: "ssh", Account: testBrowserEmail, Name: "SSH", Email: "ssh@example.invalid"},
		} {
			if err := creds.InsertGitIdentity(t.Context(), row); err != nil {
				t.Fatal(err)
			}
		}
		testBrowserSession(t, g.auth, "member@example.com", "member")
	}
	goNode, _, _, rustURL, _ := rustMeshPair(t, false, seed)
	seed(goNode)
	goNode.gitHubAPIBase = goUpstream.URL
	goHandler := goNode.Handler()
	client := &http.Client{Timeout: 4 * time.Second, Transport: &http.Transport{}}
	t.Cleanup(client.CloseIdleConnections)
	var observations []map[string]any
	for _, test := range []struct {
		path, cookie string
		status       int
	}{
		{"accounts", "viewer", 200},
		{"accounts", "viewer", 200},
		{"accounts", "member", 200},
		{"repos?account=octo", "viewer", 200},
		{"repos?account=octo", "viewer", 200},
		{"repos?account=octo&cursor=2", "viewer", 200},
		{"repos?account=octo&q=ACME", "viewer", 200},
		{"branches?account=octo&owner=octo&name=alpha", "viewer", 200},
		{"branches?account=octo&owner=octo&name=missing", "viewer", 404},
		{"branches?account=octo&owner=octo&name=-bad", "viewer", 400},
		{"repos?account=octo", "member", 404},
		{"repos?account=ssh", "viewer", 400},
		{"repos?account=octo&cursor=0", "viewer", 400},
	} {
		path := "/api/github/" + test.path
		goResponse := browserRequest(t, goHandler, goNode.origin.String(), test.cookie, http.MethodGet, path, nil)
		request, err := http.NewRequestWithContext(t.Context(), http.MethodGet, rustURL+path, nil)
		if err != nil {
			t.Fatal(err)
		}
		request.Header.Set("Origin", rustURL)
		request.AddCookie(&http.Cookie{Name: "agentpack_session", Value: test.cookie})
		response, err := client.Do(request)
		if err != nil {
			t.Fatal(err)
		}
		body, err := io.ReadAll(response.Body)
		response.Body.Close()
		if err != nil {
			t.Fatal(err)
		}
		if strings.Contains(string(body), token) || response.StatusCode != test.status || goResponse.Code != test.status {
			t.Fatalf("%s: expected %d, Go %d, Rust %d", path, test.status, goResponse.Code, response.StatusCode)
		}
		if test.status == 200 {
			var goValue, rustValue any
			if json.Unmarshal(goResponse.Body.Bytes(), &goValue) != nil || json.Unmarshal(body, &rustValue) != nil || !reflect.DeepEqual(goValue, rustValue) {
				t.Fatalf("%s: response differs: Go %s, Rust %s", path, goResponse.Body, body)
			}
		} else if !strings.Contains(test.path, "name=missing") && goResponse.Body.String() != string(body) {
			t.Fatalf("%s: error differs: Go %s, Rust %s", path, goResponse.Body, body)
		}
		observations = append(observations, map[string]any{
			"path": path, "cookie": test.cookie, "status": goResponse.Code,
			"body":           strings.ReplaceAll(goResponse.Body.String(), token, "$TOKEN"),
			"redacted_error": strings.Contains(test.path, "name=missing"),
		})
	}
	if orgs.Load() != 2 || repos.Load() != 8 {
		t.Fatalf("cache or pagination differs: %d org requests, %d repo requests", orgs.Load(), repos.Load())
	}
	recordGoParity(t, "http.json", observations)
	exchangesMu.Lock()
	defer exchangesMu.Unlock()
	recordGoParity(t, "github.json", exchanges)
}
