package network

import (
	"encoding/json"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"
)

func TestCrewOriginRelay(t *testing.T) {
	const session = "session-tools-fixture"
	secret := strings.Repeat("c", 64)
	first, next := CrewAttemptID("route:fixture-item", 1), CrewAttemptID("route:fixture-item", 2)
	home := t.TempDir()
	type forwarded struct {
		proof    []string
		body     []byte
		trailers http.Header
		length   int64
	}
	seen := make(chan forwarded, 16)
	upstream := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		body, err := io.ReadAll(r.Body)
		if err != nil {
			t.Error(err)
		}
		seen <- forwarded{r.Header.Values(crewDeliveryHeader), body, r.Trailer, r.ContentLength}
		w.WriteHeader(http.StatusNoContent)
	}))
	t.Cleanup(upstream.Close)
	if err := os.MkdirAll(filepath.Dir(ChatToolsTokenPath(home, session)), 0o700); err != nil {
		t.Fatal(err)
	}
	data, err := json.Marshal(NodeRecord{Address: strings.TrimPrefix(upstream.URL, "http://"), Secret: secret})
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(home, "network", "node.json"), data, 0o600); err != nil {
		t.Fatal(err)
	}

	cs := NewConversationSession(nil, nil)
	cs.crewAttempt, cs.crewPrompting, cs.delivering = first, true, 1
	tools := newChatTools(home, session, func(string) string {
		t.Error("gated relay fell back to the legacy attestation")
		return ""
	}, func(token, capability string) string { return cs.crewOriginProof(secret, token, capability) })
	if tools.Close == nil {
		t.Fatal("start gated chat tools relay")
	}
	t.Cleanup(tools.Close)
	client := &http.Client{Timeout: 4 * time.Second}
	t.Cleanup(client.CloseIdleConnections)
	const envelope = `{"jsonrpc":"2.0","id":9007199254740993,"method":"tools/call","params":%s}`
	const args = `"name":"read_fixture","arguments":{"count":9007199254740993}`
	call := func(params string) string { return strings.Replace(envelope, "%s", params, 1) }
	withMeta := func(meta string) string { return call("{" + args + `,"_meta":` + meta + "}") }
	withCapability := func(capability string) string {
		return withMeta(`{"progressToken":"fixture","ai.opencode/sessionID":"opencode-fixture","` + crewOriginKey + `":"` + capability + `"}`)
	}
	request := func(body string) *http.Request {
		t.Helper()
		req, err := http.NewRequestWithContext(t.Context(), http.MethodPost, tools.URL, strings.NewReader(body))
		if err != nil {
			t.Fatal(err)
		}
		req.Header.Set("Authorization", "Bearer "+tools.token)
		req.Header.Set("Content-Type", "application/json")
		return req
	}
	send := func(req *http.Request, status int) {
		t.Helper()
		response, err := client.Do(req)
		if err != nil {
			t.Fatal(err)
		}
		defer response.Body.Close()
		if response.StatusCode != status {
			t.Fatalf("relay status = %d, want %d", response.StatusCode, status)
		}
	}
	assertForwarded := func(attempt string) {
		t.Helper()
		select {
		case got := <-seen:
			if len(got.proof) != 1 || got.proof[0] != signCrewDelivery(secret, tools.token, attempt) {
				t.Fatal("gateway did not receive the exact worker attestation")
			}
			if got.length != int64(len(got.body)) || len(got.trailers) != 0 || strings.Contains(string(got.body), crewOriginKey) {
				t.Fatal("rewritten body leaked private metadata or framing")
			}
			var call struct {
				ID     json.RawMessage
				Method string
				Params struct {
					Name      string
					Arguments json.RawMessage
					Meta      map[string]string `json:"_meta"`
				}
			}
			if err := json.Unmarshal(got.body, &call); err != nil || len(call.Params.Meta) != 2 || call.Params.Meta["progressToken"] != "fixture" ||
				call.Params.Meta["ai.opencode/sessionID"] != "opencode-fixture" ||
				call.Method != "tools/call" || string(call.ID) != "9007199254740993" || call.Params.Name != "read_fixture" ||
				string(call.Params.Arguments) != `{"count":9007199254740993}` {
				t.Fatal("relay changed public MCP fields")
			}
		default:
			t.Fatal("gateway did not receive the call")
		}
	}
	assertBlocked := func(req *http.Request, status int) {
		t.Helper()
		send(req, status)
		select {
		case <-seen:
			t.Fatal("denied call reached the gateway")
		default:
		}
	}

	// The synthetic adapter freezes the capability before a call reaches the relay.
	firstCap := crewOriginCapability(secret, tools.token, first)
	for _, control := range []string{
		`{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"fixture","version":"1"}}}`,
		`{"jsonrpc":"2.0","method":"notifications/initialized"}`,
		`{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{"cursor":"next"}}`,
		`{"jsonrpc":"2.0","id":3,"method":"ping"}`,
	} {
		unauthorized := request(control)
		unauthorized.Header.Del("Authorization")
		assertBlocked(unauthorized, http.StatusForbidden)
		authorized := request(control)
		authorized.Header.Set(crewDeliveryHeader, signCrewDelivery(secret, tools.token, first))
		send(authorized, http.StatusNoContent)
		select {
		case got := <-seen:
			if len(got.proof) != 0 || string(got.body) != control {
				t.Fatal("negotiation received a tool attestation or changed payload")
			}
		default:
			t.Fatal("gateway did not receive negotiation")
		}
	}
	controlWithCapability := strings.Replace(withCapability(firstCap), `"tools/call"`, `"tools/list"`, 1)
	assertBlocked(request(controlWithCapability), http.StatusBadRequest)
	get := request("")
	get.Method = http.MethodGet
	assertBlocked(get, http.StatusMethodNotAllowed)
	late := request(withCapability(firstCap))
	accepted := request(withCapability(firstCap))
	accepted.Header.Add(crewDeliveryHeader, signCrewDelivery(secret, tools.token, next))
	accepted.Header.Add(crewDeliveryHeader, "forged")
	accepted.ContentLength = -1
	accepted.Trailer = http.Header{crewDeliveryHeader: {"forged trailer"}}
	send(accepted, http.StatusNoContent)
	assertForwarded(first)

	cs.mu.Lock()
	cs.crewAttempt = next
	cs.mu.Unlock()
	assertBlocked(late, http.StatusForbidden)
	nextCap := crewOriginCapability(secret, tools.token, next)
	for _, tc := range []struct {
		name, body string
		status     int
	}{
		{"missing", call("{" + args + "}"), http.StatusForbidden},
		{"non-string", withMeta(`{"` + crewOriginKey + `":true}`), http.StatusForbidden},
		{"null", withMeta(`{"` + crewOriginKey + `":null}`), http.StatusForbidden},
		{"short", withCapability("bad"), http.StatusForbidden},
		{"non-hex", withCapability(strings.Repeat("g", 64)), http.StatusForbidden},
		{"wrong-value", withCapability(strings.Repeat("f", 64)), http.StatusForbidden},
		{"wrong-token", withCapability(crewOriginCapability(secret, "other.token", next)), http.StatusForbidden},
		{"duplicate-capability", withMeta(`{"` + crewOriginKey + `":"` + firstCap + `","` + crewOriginKey + `":"` + nextCap + `"}`), http.StatusBadRequest},
		{"duplicate-meta", call("{" + args + `,"_meta":{},"_m\u0065ta":{}}`), http.StatusBadRequest},
		{"duplicate-params", strings.TrimSuffix(withCapability(nextCap), "}") + `,"params":{}}`, http.StatusBadRequest},
		{"duplicate-method", strings.TrimSuffix(withCapability(nextCap), "}") + `,"method":"tools/call"}`, http.StatusBadRequest},
		{"case-alias", strings.TrimSuffix(withCapability(nextCap), "}") + `,"Method":"tools/list"}`, http.StatusBadRequest},
		{"batch", "[" + withCapability(nextCap) + "]", http.StatusBadRequest},
		{"trailing-value", withCapability(nextCap) + " {}", http.StatusBadRequest},
		{"over-limit", strings.Repeat(" ", 1<<20) + withCapability(nextCap), http.StatusRequestEntityTooLarge},
	} {
		t.Run(tc.name, func(t *testing.T) {
			r := request(tc.body)
			r.Header.Set(crewDeliveryHeader, signCrewDelivery(secret, tools.token, next))
			assertBlocked(r, tc.status)
		})
	}
	for _, headers := range []http.Header{
		{"Authorization": {"Bearer invalid"}},
		{"Authorization": {"Bearer " + tools.token, "Bearer " + tools.token}},
		{"Origin": {"http://127.0.0.1"}, "Connection": {"Origin"}},
		{"Connection": {"Authorization"}},
		{"Forwarded": {"for=127.0.0.1"}},
	} {
		r := request(withCapability(nextCap))
		for k, v := range headers {
			r.Header[k] = v
		}
		assertBlocked(r, http.StatusForbidden)
	}
	compressed := request(withCapability(nextCap))
	compressed.Header["Content-Encoding"] = []string{"", "gzip"}
	assertBlocked(compressed, http.StatusUnsupportedMediaType)
	overLimit := request(strings.Repeat(" ", 1<<20) + withCapability(nextCap))
	overLimit.ContentLength = -1
	assertBlocked(overLimit, http.StatusRequestEntityTooLarge)
	send(request(withCapability(nextCap)), http.StatusNoContent)
	assertForwarded(next)

	cs.mu.Lock()
	cs.crewRevoked = true
	cs.mu.Unlock()
	assertBlocked(request(withCapability(nextCap)), http.StatusForbidden)
}
