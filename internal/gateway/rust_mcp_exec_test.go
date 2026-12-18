//go:build darwin || linux

package gateway

import (
	"bytes"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"net/url"
	"os"
	"path/filepath"
	"reflect"
	"strings"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/gateway/mesh"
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
