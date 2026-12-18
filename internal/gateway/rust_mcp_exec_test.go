//go:build darwin || linux

package gateway

import (
	"bytes"
	"encoding/json"
	"fmt"
	"net/http"
	"net/http/httptest"
	"net/url"
	"os"
	"path/filepath"
	"reflect"
	"strings"
	"sync"
	"sync/atomic"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/gateway/mesh"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/session"
)

func TestRustMCPPeerExecGoParity(t *testing.T) {
	const route = "/api/exec"
	dir := t.TempDir()
	captured := make(chan goPeerExchange, 1)
	goNode, _, owner, local, peer := rustMeshPairObserved(t, false, func(w http.ResponseWriter, r *http.Request, next http.Handler) {
		if r.URL.Path != route || os.Getenv("AGENTPACK_RECORD_PARITY") == "" {
			next.ServeHTTP(w, r)
			return
		}
		x := observeGoPeer(w, r, next)
		x.Input = strings.ReplaceAll(x.Input, dir, "$CHECKOUT")
		captured <- x
	})
	client := &http.Client{Timeout: time.Second}
	t.Cleanup(client.CloseIdleConnections)
	request := func(path string) *http.Request {
		t.Helper()
		data, err := json.Marshal(map[string]any{"cmd": "printf mesh-exec > proof; /bin/cat proof", "cwd": dir, "timeout_ms": 1000})
		if err != nil {
			t.Fatal(err)
		}
		req := httptest.NewRequest(http.MethodPost, path, bytes.NewReader(data))
		req.Header.Set("Content-Type", "application/json")
		return req.WithContext(session.WithActor(req.Context(), owner))
	}
	fromGo := func() (int, *json.Decoder) {
		w := httptest.NewRecorder()
		target, err := url.Parse("http://" + peer)
		if err != nil {
			t.Fatal(err)
		}
		mesh.ProxyTo(w, request("http://localhost/api/exec?node=rust-node"), goNode, "rust-node", target)
		return w.Code, json.NewDecoder(w.Body)
	}
	fromRust := func() (int, *json.Decoder) {
		r := request(local + "/api/exec?node=go-node")
		r.RequestURI = ""
		r.AddCookie(&http.Cookie{Name: "agentpack_session", Value: "viewer"})
		r.Header.Set("Origin", local)
		res, err := client.Do(r)
		if err != nil {
			t.Fatal(err)
		}
		t.Cleanup(func() { res.Body.Close() })
		return res.StatusCode, json.NewDecoder(res.Body)
	}
	var want map[string]any
	for _, lane := range []struct {
		name string
		call func() (int, *json.Decoder)
	}{{"Go destination", fromRust}, {"Rust destination", fromGo}} {
		code, reply := lane.call()
		var value map[string]any
		if err := reply.Decode(&value); err != nil || code != 200 {
			t.Fatalf("%s: %d %+v %v", lane.name, code, value, err)
		}
		if value["output"] != "mesh-exec" || value["exit_code"] != float64(0) {
			t.Fatalf("%s: unexpected command result %+v", lane.name, value)
		}
		proof := filepath.Join(dir, "proof")
		data, err := os.ReadFile(proof)
		if err != nil || string(data) != "mesh-exec" {
			t.Fatalf("%s did not run the command: %q %v", lane.name, data, err)
		}
		if err := os.Remove(proof); err != nil {
			t.Fatal(err)
		}
		if want == nil {
			want = value
			recordGoParity(t, "file.json", []string{string(data)})
		} else if !reflect.DeepEqual(want, value) {
			t.Fatalf("Go %+v, Rust %+v", want, value)
		}
	}
	if os.Getenv("AGENTPACK_RECORD_PARITY") != "" {
		select {
		case exchange := <-captured:
			recordGoParity(t, "peer.json", []goPeerExchange{exchange})
		default:
			t.Fatal("Go peer exchange was not observed")
		}
	}

}

func TestRustMCPPeerOAuthGoParity(t *testing.T) {
	var renewed atomic.Int32
	var mu sync.Mutex
	var provider, refresh []goPeerExchange
	var lists []any
	providerHandler := http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "application/json")
		if r.URL.Path == "/token" {
			if err := r.ParseForm(); err != nil || r.Form.Get("refresh_token") != "fixture-refresh" {
				t.Error("provider received the wrong refresh request")
				http.Error(w, "invalid token", 400)
				return
			}
			renewed.Add(1)
			fmt.Fprint(w, `{"access_token":"fixture-new-access","refresh_token":"fixture-new-refresh","token_type":"Bearer","expires_in":3600}`)
			return
		}
		if r.Header.Get("Authorization") != "Bearer fixture-new-access" {
			http.Error(w, "expired", 401)
			return
		}
		var rpc struct {
			ID     json.RawMessage
			Method string
		}
		if err := json.NewDecoder(r.Body).Decode(&rpc); err != nil {
			t.Error(err)
			w.WriteHeader(400)
			return
		}
		switch rpc.Method {
		case "initialize":
			fmt.Fprintf(w, `{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2025-11-25","capabilities":{"tools":{}},"serverInfo":{"name":"fake","version":"1"}}}`, rpc.ID)
		case "tools/list":
			fmt.Fprintf(w, `{"jsonrpc":"2.0","id":%s,"result":{"tools":[{"name":"ping","description":"Ping","inputSchema":{"type":"object"}}]}}`, rpc.ID)
		default:
			w.WriteHeader(202)
		}
	})
	upstream := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if os.Getenv("AGENTPACK_RECORD_PARITY") == "" {
			providerHandler.ServeHTTP(w, r)
			return
		}
		x := observeGoPeer(w, r, providerHandler)
		if r.URL.Path == "/mcp" {
			if r.Header.Get("Authorization") == "Bearer fixture-new-access" {
				x.Request["Authorization"] = "new-access"
			}
			for _, data := range []*string{&x.Input, &x.Body} {
				var rpc map[string]json.RawMessage
				if json.Unmarshal([]byte(*data), &rpc) == nil && rpc["id"] != nil {
					rpc["id"] = json.RawMessage(`"$RPC_ID"`)
					normalized, _ := json.Marshal(rpc)
					*data = string(normalized)
				}
			}
		}
		mu.Lock()
		provider = append(provider, x)
		mu.Unlock()
	}))
	t.Cleanup(upstream.Close)
	const delegated = "delegated"
	const takeover = "takeover"
	must := func(err error) {
		t.Helper()
		if err != nil {
			t.Fatal(err)
		}
	}
	seed := func(g *Gateway) {
		_, err := g.store.DB.Exec(`INSERT INTO mesh_settings(key,value) VALUES ('main_node','go-node') ON CONFLICT(key) DO UPDATE SET value=excluded.value`)
		must(err)
		for _, spec := range []struct {
			id   string
			late time.Duration
		}{{delegated, time.Second}, {takeover, time.Hour}} {
			expires := time.Now().Add(-spec.late).UTC()
			initial := fmt.Sprintf(`{"status":"connected","generation":1,"renewer":"go-node","token":{"access_token":"fixture-old-access","refresh_token":"fixture-refresh","issued_at":%q,"expiry":%q}}`, expires.Add(-time.Minute).Format(time.RFC3339), expires.Format(time.RFC3339))
			_, err = g.store.DB.Exec(`INSERT INTO mcp_credentials(id,match,kind,account,client,state,created_node) VALUES(?,?,'oauth',?,?,?,'go-node')`,
				spec.id, upstream.URL+"/mcp", testBrowserEmail, fmt.Sprintf(`{"client_id":"fixture","token_url":%q}`, upstream.URL+"/token"), initial)
			must(err)
		}
	}
	goNode, rustNode, _, base, _ := rustMeshPairObserved(t, false, func(w http.ResponseWriter, r *http.Request, next http.Handler) {
		if !strings.HasSuffix(r.URL.Path, "/refresh") || os.Getenv("AGENTPACK_RECORD_PARITY") == "" {
			next.ServeHTTP(w, r)
			return
		}
		x := observeGoPeer(w, r, next)
		var response map[string]any
		if json.Unmarshal([]byte(x.Body), &response) == nil {
			response["connect_url"] = "$CONNECT"
			if _, present := response["expires_at"]; present {
				response["expires_at"] = "$EXPIRY"
			}
			body, _ := json.Marshal(response)
			x.Body = string(body)
		}
		mu.Lock()
		refresh = append(refresh, x)
		mu.Unlock()
	}, func(g *Gateway) {
		seed(g)
		_, err := g.store.DB.Exec("INSERT INTO registry_peers(node_id,mesh) VALUES ('go-node',1) ON CONFLICT(node_id) DO UPDATE SET mesh=1")
		must(err)
		owner := session.Actor{Kind: "browser", User: testBrowserEmail, Incarnation: "mesh-owner"}
		directory := t.TempDir()
		for _, id := range []string{delegated, takeover} {
			chat := "session-oauth-" + id
			must(session.UpsertSession(t.Context(), g.store.DB, session.SessionInfo{
				ID: chat, NodeID: "rust-node", Transport: "acp", Directory: directory, Harness: "claude", Mode: "default",
				StartedBy: &owner, Tools: true, CodeMode: true,
			}))
			token := network.ChatToolsTokenPath(g.options.Home, chat)
			must(os.MkdirAll(filepath.Dir(token), 0700))
			must(os.WriteFile(token, []byte(chat+".fixture"), 0600))
			must(os.WriteFile(filepath.Join(filepath.Dir(token), "mcp-code-servers.json"), []byte(fmt.Sprintf(`{"remote":{"url":%q,"credential":%q}}`, upstream.URL+"/mcp", id)), 0600))
		}
	})
	seed(goNode)
	client := &http.Client{Timeout: 4 * time.Second}
	t.Cleanup(client.CloseIdleConnections)
	list := func(id string) {
		t.Helper()
		chat := "session-oauth-" + id
		req, err := http.NewRequestWithContext(t.Context(), http.MethodPost, base+"/mcp", strings.NewReader(`{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}}`))
		must(err)
		req.Header.Set("Content-Type", "application/json")
		req.Header.Set("Accept", "application/json, text/event-stream")
		req.Header.Set("Authorization", "Bearer "+chat+".fixture")
		res, err := client.Do(req)
		must(err)
		var response struct {
			Result struct {
				Tools []struct{ Name, Description string }
			}
		}
		err = json.NewDecoder(res.Body).Decode(&response)
		res.Body.Close()
		must(err)
		listed := false
		for _, tool := range response.Result.Tools {
			listed = listed || tool.Name == "execute" && strings.Contains(tool.Description, "mcp__remote__ping")
		}
		if res.StatusCode != 200 || !listed {
			t.Fatalf("delegated server unavailable, status %d, renewals %d", res.StatusCode, renewed.Load())
		}
		lists = append(lists, map[string]any{"credential": id, "status": res.StatusCode, "listed": listed})
	}
	list(delegated)
	list(delegated)
	row, err := goNode.loadMCPCredential(t.Context(), delegated)
	must(err)
	if row.State.Generation != 2 || row.State.Renewer != "go-node" {
		t.Fatalf("Go Main did not record the rotation")
	}
	delegatedResult := []any{row.State.Generation, row.State.Renewer}
	list(takeover)
	row, err = rustNode.loadMCPCredential(t.Context(), takeover)
	must(err)
	if row.State.Generation != 2 || row.State.Renewer != "rust-node" {
		t.Fatal("Rust did not take over the overdue renewal")
	}
	takeoverResult := []any{row.State.Generation, row.State.Renewer}
	row, err = goNode.loadMCPCredential(t.Context(), takeover)
	must(err)
	if row.State.Generation > 1 && row.State.Renewer != "rust-node" {
		t.Fatal("Go Main also rotated the overdue credential")
	}
	if got := renewed.Load(); got != 2 {
		t.Fatalf("expected one rotation per credential, got %d", got)
	}

	mu.Lock()
	defer mu.Unlock()
	recordGoParity(t, "provider.json", provider)
	recordGoParity(t, "peer.json", refresh)
	recordGoParity(t, "lists.json", lists)
	recordGoParity(t, "state.json", []any{delegatedResult, takeoverResult, row.State.Generation, renewed.Load()})

}
