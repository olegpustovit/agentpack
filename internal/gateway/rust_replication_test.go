//go:build darwin || linux

package gateway

import (
	"encoding/json"
	"fmt"
	"github.com/olegpustovit/agentpack/internal/state"
	"io"
	"net/http"
	"net/url"
	"runtime"
	"strings"
	"testing"
	"time"
)

func TestRustReplicationGoParity(t *testing.T) {
	goNode, rustNode, _, base, addr := rustMeshPair(t, false)
	ctx := t.Context()
	client := &http.Client{Timeout: time.Second}
	defer client.CloseIdleConnections()
	check := func(err error) {
		t.Helper()
		if err != nil {
			t.Fatal(err)
		}
	}
	request := func(method, path, body string, want int) string {
		t.Helper()
		req, err := http.NewRequestWithContext(ctx, method, base+path, strings.NewReader(body))
		check(err)
		req.AddCookie(&http.Cookie{Name: "agentpack_session", Value: "viewer"})
		req.Header.Set("Origin", base)
		resp, err := client.Do(req)
		check(err)
		defer resp.Body.Close()
		data, err := io.ReadAll(resp.Body)
		check(err)
		if resp.StatusCode != want {
			t.Fatalf("%s: %d %s", path, resp.StatusCode, data)
		}
		return string(data)
	}
	target, err := url.Parse("http://" + addr)
	check(err)
	request("GET", "/api/sync/log?schema=0", "", 403)
	goWrite := func(sql string) { t.Helper(); _, err := goNode.store.DB.Exec(sql); check(err) }
	rustWrite := func(sql string) { t.Helper(); _, err := rustNode.store.DB.Exec(sql); check(err) }
	goWrite("INSERT INTO sessions(id,node_id,name) VALUES ('replicated','go-node','go')")
	goWrite("INSERT INTO agent_credentials(key,value) VALUES ('fixture',json_object('rev',3))")
	rustWrite("INSERT INTO agent_credentials(key,value) VALUES ('fixture',json_object('rev',2))")
	rustWrite("INSERT INTO mesh_settings(key,value) VALUES ('from-rust','ok')")
	// The first pull also enrolls the caller at the verified peer boundary.
	pull := func(g *Gateway) { t.Helper(); _, _, err := pullState(ctx, g.store, client, target, nil); check(err) }
	pull(goNode)
	request("POST", "/api/library/replication/sync", `{"peer":"go-node"}`, 200)
	deadline := time.Now().Add(time.Second)
	for {
		var count int
		check(rustNode.store.Reader.QueryRow("SELECT count(*) FROM sessions WHERE id='replicated' AND name='go'").Scan(&count))
		if count == 1 {
			break
		}
		if time.Now().After(deadline) {
			t.Fatal(request("GET", "/api/library/replication/peers", "", 200))
		}
		runtime.Gosched()
	}
	rustWrite("UPDATE sessions SET name='shared' WHERE id='replicated'")
	pull(goNode)
	relay, err := state.Open(t.TempDir())
	check(err)
	defer relay.Close()
	third := &Gateway{store: relay}
	pull(third)
	pull(third)
	for _, g := range []*Gateway{rustNode, goNode, third} {
		var name, setting string
		var rev int
		check(g.store.Reader.QueryRow("SELECT name,(SELECT value FROM mesh_settings WHERE key='from-rust'),(SELECT json_extract(value,'$.rev') FROM agent_credentials WHERE key='fixture') FROM sessions WHERE id='replicated'").Scan(&name, &setting, &rev))
		if name != "shared" || setting != "ok" || rev != 3 {
			t.Fatalf("convergence: name=%s setting=%s rev=%d", name, setting, rev)
		}
	}
	site, err := rustNode.store.SiteID(ctx)
	check(err)
	response, err := client.Get(fmt.Sprintf("%s/api/sync/log?schema=%d&origin=%x&after=0&max_bytes=2", target, replicationVersion, site))
	check(err)
	defer response.Body.Close()
	var page stateChangePage
	check(json.NewDecoder(response.Body).Decode(&page))
	if page.Transfer == nil {
		t.Fatal("expected oversized transaction")
	}
	_, err = fetchStateTransfer(ctx, client, target, page)
	check(err)
}
