package gateway

import (
	"bytes"
	"crypto/aes"
	"crypto/cipher"
	"crypto/ecdh"
	"crypto/hkdf"
	"crypto/rand"
	"crypto/sha256"
	"encoding/base64"
	"encoding/binary"
	"encoding/json"
	"fmt"
	"io"
	"maps"
	"net/http"
	"net/http/httptest"
	"net/url"
	"slices"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/state"
)

// pushDevice is a browser subscription: it decrypts what the push service receives (RFC 8291).
type pushDevice struct {
	key  *ecdh.PrivateKey
	auth []byte
}

func newPushDevice(t *testing.T) pushDevice {
	t.Helper()
	key, err := ecdh.P256().GenerateKey(rand.Reader)
	if err != nil {
		t.Fatal(err)
	}
	auth := make([]byte, 16)
	_, _ = rand.Read(auth)
	return pushDevice{key, auth}
}

func (d pushDevice) subscription(endpoint string) string {
	encode := base64.RawURLEncoding.EncodeToString
	// Shaped like PushSubscription.toJSON(), expirationTime included.
	return `{"endpoint":"` + endpoint + `","expirationTime":null,"keys":{"p256dh":"` + encode(d.key.PublicKey().Bytes()) + `","auth":"` + encode(d.auth) + `"}}`
}

func (d pushDevice) decrypt(t *testing.T, body []byte) pushMessage {
	t.Helper()
	salt, idLen := body[:16], int(body[20])
	server, err := ecdh.P256().NewPublicKey(body[21 : 21+idLen])
	if err != nil {
		t.Fatal(err)
	}
	shared, err := d.key.ECDH(server)
	if err != nil {
		t.Fatal(err)
	}
	info := append(append([]byte("WebPush: info\x00"), d.key.PublicKey().Bytes()...), server.Bytes()...)
	ikm, _ := hkdf.Key(sha256.New, shared, d.auth, string(info), 32)
	cek, _ := hkdf.Key(sha256.New, ikm, salt, "Content-Encoding: aes128gcm\x00", 16)
	nonce, _ := hkdf.Key(sha256.New, ikm, salt, "Content-Encoding: nonce\x00", 12)
	block, _ := aes.NewCipher(cek)
	gcm, _ := cipher.NewGCM(block)
	if size := binary.BigEndian.Uint32(body[16:20]); size == 0 {
		t.Fatal("record size missing")
	}
	plain, err := gcm.Open(nil, nonce, body[21+idLen:], nil)
	if err != nil {
		t.Fatal(err)
	}
	plain = bytes.TrimRight(plain, "\x00")
	var message pushMessage
	if err := json.Unmarshal(plain[:len(plain)-1], &message); err != nil {
		t.Fatal(err, string(plain))
	}
	return message
}

type pushService struct {
	mu       sync.Mutex
	bodies   [][]byte
	status   int
	requests []*http.Request
}

func (p *pushService) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	body, _ := io.ReadAll(r.Body)
	p.mu.Lock()
	defer p.mu.Unlock()
	p.bodies = append(p.bodies, body)
	p.requests = append(p.requests, r)
	status := p.status
	if status == 0 {
		status = http.StatusCreated
	}
	// Like Apple: the VAPID subject must be an https: or mailto: contact, never the loopback origin.
	if !vapidSubjectValid(r.Header.Get("Authorization")) {
		status = http.StatusForbidden
	}
	w.WriteHeader(status)
	if status == http.StatusServiceUnavailable {
		_, _ = io.WriteString(w, r.Header.Get("Authorization"))
	}
}

func vapidSubjectValid(authorization string) bool {
	token, _, _ := strings.Cut(strings.TrimPrefix(authorization, "vapid t="), ",")
	parts := strings.Split(token, ".")
	if len(parts) != 3 {
		return false
	}
	claims, err := base64.RawURLEncoding.DecodeString(parts[1])
	var jwt struct {
		Sub string `json:"sub"`
	}
	if err != nil || json.Unmarshal(claims, &jwt) != nil {
		return false
	}
	contact, err := url.Parse(jwt.Sub)
	return err == nil && (contact.Scheme == "https" && contact.Host != "" && !strings.HasPrefix(contact.Hostname(), "127.") || contact.Scheme == "mailto" && strings.Contains(contact.Opaque, "@"))
}

func (p *pushService) setStatus(status int) {
	p.mu.Lock()
	defer p.mu.Unlock()
	p.status = status
}

func (p *pushService) take() ([][]byte, []*http.Request) {
	p.mu.Lock()
	defer p.mu.Unlock()
	bodies, requests := p.bodies, p.requests
	p.bodies, p.requests = nil, nil
	return bodies, requests
}

func TestPushSubscriptionsAndTransitions(t *testing.T) {
	g, origin := identityGateway(t, t.TempDir(), nil)
	service := &pushService{}
	server := httptest.NewTLSServer(service)
	defer server.Close()
	g.push.client = server.Client()
	previous := pushServices
	pushServices = append(slices.Clone(pushServices), "127.0.0.1")
	t.Cleanup(func() { pushServices = previous })
	testBrowserSession(t, g.auth, testBrowserEmail, "owner")
	testBrowserSession(t, g.auth, "member@example.com", "member")
	handler := g.Handler()
	call := func(method, path, body, token string) int {
		r := httptest.NewRequest(method, origin.String()+path, strings.NewReader(body))
		r.Header.Set("Origin", origin.String())
		if token != "" {
			r.AddCookie(&http.Cookie{Name: "agentpack_session", Value: token})
		}
		w := httptest.NewRecorder()
		handler.ServeHTTP(w, r)
		return w.Code
	}
	keyRequest := httptest.NewRequest(http.MethodGet, origin.String()+"/api/push/key", nil)
	keyRequest.AddCookie(&http.Cookie{Name: "agentpack_session", Value: "owner"})
	keyResponse := httptest.NewRecorder()
	handler.ServeHTTP(keyResponse, keyRequest)
	var keyWire map[string]string
	if err := json.Unmarshal(keyResponse.Body.Bytes(), &keyWire); err != nil || keyResponse.Code != http.StatusOK || len(keyWire) != 1 || keyWire["public_key"] == "" {
		t.Fatalf("unexpected public key response: %d %v", keyResponse.Code, err)
	}
	owner, member := newPushDevice(t), newPushDevice(t)
	if code := call("POST", "/api/push/subscription", owner.subscription(server.URL+"/owner"), ""); code != 401 {
		t.Fatal("anonymous subscribe", code)
	}
	if code := call("POST", "/api/push/subscription", owner.subscription("http://push.example/owner"), "owner"); code != 400 {
		t.Fatal("plain HTTP endpoint", code)
	}
	if code := call("POST", "/api/push/subscription", owner.subscription("https://metadata.internal/owner"), "owner"); code != 400 {
		t.Fatal("endpoint outside the browser push services", code)
	}
	if code := call("POST", "/api/push/subscription", owner.subscription(server.URL+"/owner"), "owner"); code != 204 {
		t.Fatal("subscribe", code)
	}
	if code := call("POST", "/api/push/subscription", member.subscription(server.URL+"/member"), "member"); code != 204 {
		t.Fatal("member subscribe", code)
	}
	if code := call("POST", "/api/push/test", `{"endpoint":"`+server.URL+`/owner"}`, "owner"); code != 204 {
		t.Fatal("test push", code)
	}
	if bodies, _ := service.take(); len(bodies) != 1 || owner.decrypt(t, bodies[0]).Tag != "agentpack-test" {
		t.Fatal("test push not delivered", len(bodies))
	}
	if code := call("POST", "/api/push/test", `{"endpoint":"`+server.URL+`/owner"}`, "member"); code != 404 {
		t.Fatal("member tested another account's subscription", code)
	}

	if code := call("DELETE", "/api/push/subscription", `{"endpoint":"`+server.URL+`/owner"}`, "member"); code != 204 {
		t.Fatal("foreign unsubscribe response", code)
	}
	subs, err := g.store.Push().Subscribers(t.Context(), state.PushFilter{Endpoint: server.URL + "/owner", Email: testBrowserEmail})
	if err != nil || len(subs) != 1 {
		t.Fatalf("another account removed the subscription: %v", err)
	}
	service.setStatus(http.StatusServiceUnavailable)
	if err := g.sendPush(t.Context(), subs[0], pushMessage{Tag: "fixture"}); err == nil || err.Error() != "push service returned HTTP 503" {
		t.Fatal("provider refusal did not produce a safe status-only error")
	}
	service.setStatus(0)
	service.take()

	// A locally started session (no owner email) belongs to the owner account.
	db := g.store.DB
	if _, err := db.Exec(`INSERT INTO sessions(id,name,directory,harness,transport,conversation_state,node_id)
 VALUES ('session-a','','/work/api','claude','acp','working',(SELECT node_id FROM local_node WHERE id=1))`); err != nil {
		t.Fatal(err)
	}
	if count, err := g.pushPass(t.Context()); err != nil || count != 0 {
		t.Fatal("baseline sent", count, err)
	}
	request := `{"seq":4,"kind":"permission_request","payload":{"requestId":"p1","tool":"execute","summary":"rm -rf private-secret","options":[{"id":"yes","label":"Allow","kind":"allow_once"},{"id":"always","label":"Always","kind":"allow_always"},{"id":"no","label":"Deny","kind":"reject_once"}]}}`
	if _, err := db.Exec(`INSERT INTO conversation_events(session_id,seq,body) VALUES ('session-a',4,?)`, request); err != nil {
		t.Fatal(err)
	}
	if _, err := db.Exec(`UPDATE sessions SET conversation_state='needs_you',last_seq=4,title='private prompt text' WHERE id='session-a'`); err != nil {
		t.Fatal(err)
	}
	if count, err := g.pushPass(t.Context()); err != nil || count != 1 {
		t.Fatal("needs_you", count, err)
	}
	bodies, requests := service.take()
	if len(bodies) != 1 || requests[0].URL.Path != "/owner" || !strings.HasPrefix(requests[0].Header.Get("Authorization"), "vapid ") || requests[0].Header.Get("Topic") == "" {
		t.Fatalf("delivery %d %v", len(bodies), requests)
	}
	if strings.Contains(string(bodies[0]), "private") {
		t.Fatal("payload is not encrypted")
	}
	message := owner.decrypt(t, bodies[0])
	raw, _ := json.Marshal(message)
	if message.Title != "api" || message.Body != "Claude Code\nWants to run a command" || message.Timestamp == 0 || message.RequestID != "p1" || message.URL != "/sessions/local/session-a" ||
		len(message.Actions) != 2 || message.Actions[0].OptionID != "yes" || message.Actions[1].OptionID != "no" ||
		strings.Contains(string(raw), "private") {
		t.Fatalf("message %s", raw)
	}
	if count, _ := g.pushPass(t.Context()); count != 0 {
		t.Fatal("repeated needs_you", count)
	}

	// Answered, then finished: one "finished" notification, deduplicated by sequence.
	if _, err := db.Exec(`UPDATE sessions SET conversation_state='working',last_seq=5 WHERE id='session-a'`); err != nil {
		t.Fatal(err)
	}
	_, _ = g.pushPass(t.Context())
	// The turn ends with a background shell still open: waiting, not finished.
	if _, err := db.Exec(`UPDATE sessions SET conversation_state='idle',last_seq=6,waiting='[{"kind":"shell"}]' WHERE id='session-a'`); err != nil {
		t.Fatal(err)
	}
	if count, err := g.pushPass(t.Context()); err != nil || count != 0 {
		t.Fatal("finished while waiting", count, err)
	}
	if _, err := db.Exec(`UPDATE sessions SET waiting='' WHERE id='session-a'`); err != nil {
		t.Fatal(err)
	}
	if count, err := g.pushPass(t.Context()); err != nil || count != 1 {
		t.Fatal("finished", count, err)
	}
	bodies, _ = service.take()
	if message := owner.decrypt(t, bodies[0]); message.Title != "api" || message.Body != "Claude Code\nFinished · ready for review" {
		t.Fatalf("finished %+v", message)
	}

	// A gone endpoint is forgotten; a revoked account receives nothing.
	service.setStatus(http.StatusGone)
	if _, err := db.Exec(`UPDATE sessions SET conversation_state='needs_you',last_seq=7 WHERE id='session-a'`); err != nil {
		t.Fatal(err)
	}
	if _, err := g.pushPass(t.Context()); err != nil {
		t.Fatal(err)
	}
	var left int
	if err := g.store.Reader.QueryRow("SELECT count(*) FROM push_subscriptions WHERE email=?", testBrowserEmail).Scan(&left); err != nil || left != 0 {
		t.Fatal("gone subscription kept", left, err)
	}
	service.setStatus(0)
	if _, err := db.Exec(`UPDATE users SET disabled=1 WHERE email='member@example.com';
 INSERT INTO sessions(id,directory,harness,transport,conversation_state,owner_email) VALUES ('session-b','/w','codex','acp','idle','member@example.com')`); err != nil {
		t.Fatal(err)
	}
	_, _ = g.pushPass(t.Context())
	if _, err := db.Exec(`UPDATE sessions SET conversation_state='needs_you',last_seq=1 WHERE id='session-b'`); err != nil {
		t.Fatal(err)
	}
	if count, err := g.pushPass(t.Context()); err != nil || count != 0 {
		t.Fatal("disabled account notified", count, err)
	}
	if code := call("DELETE", "/api/push/subscription", `{"endpoint":"`+server.URL+`/member"}`, "member"); code != 401 {
		t.Fatal("disabled account kept its login", code)
	}
}

func TestPushMainSendsForEveryNode(t *testing.T) {
	g, _ := identityGateway(t, t.TempDir(), nil)
	service := &pushService{}
	server := httptest.NewTLSServer(service)
	defer server.Close()
	g.push.client = server.Client()
	testBrowserSession(t, g.auth, testBrowserEmail, "owner")
	db := g.store.DB
	local, err := g.store.NodeID(t.Context())
	if err != nil {
		t.Fatal(err)
	}
	public, err := g.store.Push().PublicKey(t.Context())
	if err != nil {
		t.Fatal(err)
	}
	// A subscription that replicated from a laptop gateway, and one this gateway made.
	laptop, here := newPushDevice(t), newPushDevice(t)
	encode := base64.RawURLEncoding.EncodeToString
	for _, device := range []struct {
		device     pushDevice
		path, node string
	}{{laptop, "/laptop", "site:laptop"}, {here, "/here", local}} {
		if _, err := db.Exec(`INSERT INTO push_subscriptions(endpoint,email,p256dh,auth,public_key,created_node,created_at) VALUES (?,?,?,?,?,?,?)`,
			server.URL+device.path, testBrowserEmail, encode(device.device.key.PublicKey().Bytes()), encode(device.device.auth), public, device.node, time.Now().UnixMilli()); err != nil {
			t.Fatal(err)
		}
	}
	if _, err := db.Exec(`INSERT INTO sessions(id,directory,harness,transport,conversation_state,node_id) VALUES ('s','/w','claude','acp','working',?)`, local); err != nil {
		t.Fatal(err)
	}
	if _, err := db.Exec(`INSERT INTO mesh_nodes(node_id,name) VALUES (?,'gigacomp')`, local); err != nil {
		t.Fatal(err)
	}
	transition := func() int {
		t.Helper()
		for _, state := range []string{"working", "needs_you"} {
			if _, err := db.Exec(`UPDATE sessions SET conversation_state=?,last_seq=last_seq+1 WHERE id='s'`, state); err != nil {
				t.Fatal(err)
			}
			count, err := g.pushPass(t.Context())
			if err != nil {
				t.Fatal(err)
			}
			if state == "needs_you" {
				return count
			}
		}
		return 0
	}
	setMain := func(node string) {
		t.Helper()
		if _, err := db.Exec(`INSERT INTO mesh_settings(key,value) VALUES ('main_node',?) ON CONFLICT(key) DO UPDATE SET value=excluded.value`, node); err != nil {
			t.Fatal(err)
		}
	}

	// Without a Main, each gateway notifies the devices it subscribed.
	_, _ = g.pushPass(t.Context())
	if count := transition(); count != 1 {
		t.Fatal("no-Main fallback", count)
	}
	if _, requests := service.take(); len(requests) != 1 || requests[0].URL.Path != "/here" {
		t.Fatal("no-Main fallback reached", requests)
	}

	// Main notifies every device; the laptop's device links through its own gateway to this node.
	setMain(local)
	if count, err := g.pushPass(t.Context()); err != nil || count != 0 {
		t.Fatal("becoming Main re-announced", count, err)
	}
	if count := transition(); count != 2 {
		t.Fatal("Main", count)
	}
	bodies, requests := service.take()
	for i, request := range requests {
		if request.URL.Path == "/laptop" {
			if message := laptop.decrypt(t, bodies[i]); message.Machine != local || message.URL != "/sessions/"+url.PathEscape(local)+"/s" || !strings.HasPrefix(message.Body, "Claude Code on gigacomp\n") {
				t.Fatalf("laptop link %+v", message)
			}
		} else if message := here.decrypt(t, bodies[i]); message.Machine != "local" || !strings.HasPrefix(message.Body, "Claude Code\n") {
			t.Fatalf("local link %+v", message)
		}
	}

	// Another node is Main: this one stays quiet.
	setMain("site:laptop")
	if count := transition(); count != 0 {
		t.Fatal("non-Main sent", count)
	}

	// An older key pair from another node wins; existing subscriptions keep signing with their own.
	setMain(local)
	_, _ = g.pushPass(t.Context())
	if _, err := db.Exec(`INSERT INTO push_keys(public_key,private_key,created_at) VALUES ('older','older-private',1)`); err != nil {
		t.Fatal(err)
	}
	if current, err := g.store.Push().PublicKey(t.Context()); err != nil || current != "older" {
		t.Fatal("older key did not win", current, err)
	}
	if count := transition(); count != 2 {
		t.Fatal("after key change", count)
	}
	if _, requests := service.take(); !strings.Contains(requests[0].Header.Get("Authorization"), "k="+public) {
		t.Fatal("subscription signed with another key", requests[0].Header.Get("Authorization"))
	}
}

func TestPushProjectNamesTheMainFolderOfAWorktree(t *testing.T) {
	for _, c := range []struct {
		s    pushSession
		want string
	}{
		{pushSession{directory: "/home/o/agentpack"}, "agentpack"},
		{pushSession{directory: "/home/o/.local/share/agentpack/worktrees/c6a92db6c6cd7e32/session-952d2a", worktreeOf: "/home/o/projects/agentpack"}, "agentpack"},
		// Rows from older peers carry only the definition root.
		{pushSession{directory: "/home/o/.local/share/agentpack/worktrees/c6a92db6c6cd7e32/session-952d2a", definitionRoot: "/home/o/projects/agentpack"}, "agentpack"},
		{pushSession{directory: "/srv/site", definitionRoot: "/srv/defs"}, "site"},
	} {
		if got := pushProject(c.s); got != c.want {
			t.Errorf("pushProject(%+v) = %q, want %q", c.s, got, c.want)
		}
	}
}

// A Crew turn chat runs in a workspace named by the agent ID: its notification names the agent as
// it is called when the notification goes out and opens the thread. A build it started keeps the
// project title and session link.
func TestPushCrewChatsNameTheAgent(t *testing.T) {
	g, origin := identityGateway(t, t.TempDir(), nil)
	service := &pushService{}
	server := httptest.NewTLSServer(service)
	defer server.Close()
	g.push.client = server.Client()
	previous := pushServices
	pushServices = append(slices.Clone(pushServices), "127.0.0.1")
	t.Cleanup(func() { pushServices = previous })
	testBrowserSession(t, g.auth, testBrowserEmail, "owner")
	device := newPushDevice(t)
	r := httptest.NewRequest("POST", origin.String()+"/api/push/subscription", strings.NewReader(device.subscription(server.URL+"/owner")))
	r.Header.Set("Origin", origin.String())
	r.AddCookie(&http.Cookie{Name: "agentpack_session", Value: "owner"})
	w := httptest.NewRecorder()
	g.Handler().ServeHTTP(w, r)
	if w.Code != 204 {
		t.Fatal("subscribe", w.Code)
	}
	ctx, db := t.Context(), g.store.DB
	account := "owner-account"
	if _, err := db.Exec("UPDATE users SET incarnation=? WHERE email=?", account, testBrowserEmail); err != nil {
		t.Fatal(err)
	}
	agent, err := g.store.SaveCrewAgent(ctx, account, state.CrewAgent{Name: "Blurg"})
	if err != nil {
		t.Fatal(err)
	}
	started := `{"incarnation":"` + account + `"}`
	for _, row := range [][]string{
		{"crew-turn", "/home/o/crew/agents/" + agent.ID, `{"turn_chat":true,"thread_id":"T1","agent_id":"` + agent.ID + `"}`},
		{"crew-gone", "/home/o/crew/agents/GONE", `{"turn_chat":true,"thread_id":"T2","agent_id":"GONE"}`},
		{"crew-build", "/work/site", `{"thread_id":"T1","agent_id":"` + agent.ID + `"}`},
	} {
		if _, err := db.Exec(`INSERT INTO sessions(id,directory,harness,transport,conversation_state,owner_email,started_by,crew_link,node_id)
 VALUES (?,?,'codex','acp','working',?,?,?,(SELECT node_id FROM local_node WHERE id=1))`, row[0], row[1], testBrowserEmail, started, row[2]); err != nil {
			t.Fatal(err)
		}
	}
	// A helper the Crew Build started: its parent reports the result, so it never notifies.
	if _, err := db.Exec(`INSERT INTO sessions(id,directory,harness,transport,conversation_state,owner_email,started_by,parent_id,node_id)
 VALUES ('helper','/work/site','claude','acp','working',?,?,'crew-build',(SELECT node_id FROM local_node WHERE id=1))`, testBrowserEmail, started); err != nil {
		t.Fatal(err)
	}
	notify := func(seq int) map[string]pushMessage {
		t.Helper()
		if _, err := db.Exec("UPDATE sessions SET conversation_state='working'"); err != nil {
			t.Fatal(err)
		}
		_, _ = g.pushPass(ctx)
		if _, err := db.Exec("UPDATE sessions SET conversation_state='needs_you',last_seq=?", seq); err != nil {
			t.Fatal(err)
		}
		if _, err := g.pushPass(ctx); err != nil {
			t.Fatal(err)
		}
		bodies, _ := service.take()
		messages := map[string]pushMessage{}
		for _, body := range bodies {
			message := device.decrypt(t, body)
			messages[message.Session] = message
		}
		return messages
	}
	got := notify(1)
	for id, want := range map[string][2]string{
		"crew-turn":  {"Blurg", "/agents/t/T1"},
		"crew-gone":  {"Agent", "/agents/t/T2"},
		"crew-build": {"site", "/sessions/local/crew-build"},
	} {
		if m := got[id]; m.Title != want[0] || m.URL != want[1] {
			t.Errorf("%s: title %q url %q, want %v", id, m.Title, m.URL, want)
		}
	}
	if _, ok := got["helper"]; ok || len(got) != 3 {
		t.Errorf("helper notified: %v", slices.Collect(maps.Keys(got)))
	}
	// A Crew Build's turn ends while its own ScheduleWakeup is pending: waiting. When the wake-up
	// turn ends without scheduling another, it finished, as a person's Build does.
	if _, err := db.Exec("UPDATE sessions SET conversation_state='working'"); err != nil {
		t.Fatal(err)
	}
	_, _ = g.pushPass(ctx)
	wake := fmt.Sprintf(`[{"kind":"wake","until":%d}]`, time.Now().Add(time.Hour).UnixMilli())
	if _, err := db.Exec("UPDATE sessions SET conversation_state='idle',last_seq=3,waiting=? WHERE id IN ('crew-build','helper')", wake); err != nil {
		t.Fatal(err)
	}
	if count, err := g.pushPass(ctx); err != nil || count != 0 {
		t.Fatal("finished while a wake-up is pending", count, err)
	}
	if _, err := db.Exec("UPDATE sessions SET conversation_state='working',last_seq=4,waiting='' WHERE id IN ('crew-build','helper')"); err != nil {
		t.Fatal(err)
	}
	_, _ = g.pushPass(ctx)
	if _, err := db.Exec("UPDATE sessions SET conversation_state='idle',last_seq=5 WHERE id IN ('crew-build','helper')"); err != nil {
		t.Fatal(err)
	}
	if count, err := g.pushPass(ctx); err != nil || count != 1 {
		t.Fatal("crew build finished", count, err)
	}
	if bodies, _ := service.take(); len(bodies) != 1 || device.decrypt(t, bodies[0]).Session != "crew-build" {
		t.Fatal("finished notification", len(bodies))
	}
	agent.Name = "Zorp"
	if _, err := g.store.SaveCrewAgent(ctx, account, agent); err != nil {
		t.Fatal(err)
	}
	if m := notify(2)["crew-turn"]; m.Title != "Zorp" {
		t.Errorf("renamed agent: title %q", m.Title)
	}
}
