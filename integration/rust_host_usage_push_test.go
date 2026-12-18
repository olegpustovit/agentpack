package integration

import (
	"bytes"
	"context"
	"crypto/aes"
	"crypto/cipher"
	"crypto/ecdh"
	"crypto/ecdsa"
	"crypto/elliptic"
	"crypto/hkdf"
	"crypto/rand"
	"crypto/sha256"
	"crypto/tls"
	"crypto/x509"
	"encoding/base64"
	"encoding/json"
	"encoding/pem"
	"fmt"
	"io"
	"math/big"
	"net"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"reflect"
	"runtime"
	"strings"
	"sync/atomic"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/gateway"
	"github.com/olegpustovit/agentpack/internal/gateway/mesh"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state"
	"golang.org/x/crypto/bcrypt"
	"golang.org/x/sync/errgroup"
)

func wp14GatewayPair(t *testing.T, managedUpdate bool, seed func(*state.Store), setup ...func(string)) [2]string {
	t.Helper()
	host := rustHost(t)
	library := os.Getenv("AGENTPACK_RUST_DB")
	if library == "" {
		t.Skip("set AGENTPACK_RUST_DB to the DB dylib")
	}
	root := t.TempDir()
	isolateParityHomes(t, root)(t)
	t.Setenv("OPENCODE_DATA_DIR", t.TempDir())
	t.Setenv("TS_SOCKET", filepath.Join(root, "offline.sock"))
	t.Setenv("AGENTPACK_TEST_HOME", os.Getenv("AGENTPACK_HOME"))
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	goHome, rustHome := filepath.Join(root, "go"), filepath.Join(root, "rust")
	if err := os.Mkdir(rustHome, 0700); err != nil {
		t.Fatal(err)
	}
	store, err := state.Open(goHome)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = store.Close() })
	if err := store.BindNode(t.Context(), "wp14-node"); err != nil {
		t.Fatal(err)
	}
	pass, err := bcrypt.GenerateFromPassword([]byte("fixture password"), bcrypt.MinCost)
	if err != nil {
		t.Fatal(err)
	}
	now := time.Now()
	for _, user := range []string{"owner", "member"} {
		email := user + "@example.com"
		wp14Exec(t, store, "INSERT INTO users(email,role,password_hash,incarnation) VALUES(?,?,?,?)", email, user, string(pass), user)
		hash := sha256.Sum256([]byte(user))
		wp14Exec(t, store, "INSERT INTO auth_sessions(token_hash,email,created_at,expires_at) VALUES(?,?,?,?)", hash[:], email, now.UnixMilli(), now.Add(time.Hour).UnixMilli())
	}
	if seed != nil {
		seed(store)
	}
	if err := store.Close(); err != nil {
		t.Fatal(err)
	}
	copyParityFile(t, filepath.Join(goHome, "state.db"), filepath.Join(rustHome, "state.db"), 0600)
	for _, prepare := range setup {
		prepare(rustHome)
	}
	return wp14StartPair(t, root, goHome, rustHome, host, library, managedUpdate)
}

func wp14StartPair(t *testing.T, root, goHome, rustHome, host, library string, managedUpdate bool) [2]string {
	t.Helper()
	binary := installBrowserParity(t, root, host, library)
	socket, only := mesh.Tailscale.Socket, mesh.Tailscale.UseSocketOnly
	mesh.Tailscale.Socket, mesh.Tailscale.UseSocketOnly = filepath.Join(goHome, "offline.sock"), true
	t.Cleanup(func() { mesh.Tailscale.Socket, mesh.Tailscale.UseSocketOnly = socket, only })
	ctx, cancel := context.WithCancel(t.Context())
	done := make(chan error, 1)
	options := gateway.GatewayOptions{Home: goHome, Address: "127.0.0.1:0", Version: "0.1.0", Assets: gateway.WebAssets()}
	if managedUpdate {
		options.Update = func(ctx context.Context, version string, progress func(gateway.UpdatePhase)) error {
			progress(gateway.UpdateDownloading)
			request, err := http.NewRequestWithContext(ctx, "GET", "https://github.com/olegpustovit/agentpack/releases/download/v"+version+"/agentpack-installer.sh", nil)
			if err != nil {
				return err
			}
			response, err := http.DefaultClient.Do(request)
			if err != nil {
				return err
			}
			response.Body.Close()
			return fmt.Errorf("could not download the release installer")
		}
	}
	go func() { done <- gateway.ServeGateway(ctx, options) }()
	t.Cleanup(func() {
		cancel()
		if err := <-done; err != nil {
			t.Error(err)
		}
	})
	var rustURL string
	if managedUpdate {
		record, _, _ := startManagedRust(t, binary, rustHome)
		rustURL = "http://" + record.Address
	} else {
		rustURL = startRustBrowser(t, binary, rustHome)
	}
	if err := gateway.WaitForGateway(ctx, goHome); err != nil {
		t.Fatal(err)
	}
	goURL, err := gateway.GatewayURL(goHome)
	if err != nil {
		t.Fatal(err)
	}
	return [2]string{goURL, rustURL}
}

func wp14Exec(t *testing.T, db *state.Store, sql string, args ...any) {
	t.Helper()
	if _, err := db.DB.ExecContext(t.Context(), sql, args...); err != nil {
		t.Fatal(err)
	}
}

func wp14Call(t *testing.T, host, method, path, user, body string, status int) map[string]any {
	t.Helper()
	response, err := wp14Request(t.Context(), host, method, path, user, body, status)
	if err != nil {
		t.Fatal(err)
	}
	return response
}

func wp14Request(ctx context.Context, host, method, path, user, body string, status int) (map[string]any, error) {
	request, err := http.NewRequestWithContext(ctx, method, host+path, strings.NewReader(body))
	if err != nil {
		return nil, err
	}
	request.Header.Set("Origin", host)
	if body != "" {
		request.Header.Set("Content-Type", "application/json")
	}
	if user != "" {
		request.AddCookie(&http.Cookie{Name: "agentpack_session", Value: user})
	}
	client := http.Client{Timeout: 2 * time.Second, Transport: &http.Transport{}}
	defer client.CloseIdleConnections()
	response, err := client.Do(request)
	if err != nil {
		return nil, err
	}
	defer response.Body.Close()
	data, err := io.ReadAll(response.Body)
	if err != nil {
		return nil, err
	}
	if response.StatusCode != status {
		return nil, fmt.Errorf("%s %s: got %d, want %d: %s", method, path, response.StatusCode, status, data)
	}
	if status != 200 {
		return nil, nil
	}
	var result map[string]any
	if err := json.Unmarshal(data, &result); err != nil {
		return nil, err
	}
	return result, nil
}

func TestRustUsageGoParity(t *testing.T) {
	at := time.Date(2026, time.January, 1, 0, 0, 0, 0, time.UTC)
	record := goParityFixtureDir(t) != ""
	var seed []string
	hosts := wp14GatewayPair(t, false, func(db *state.Store) {
		actor := &session.Actor{Kind: "browser", User: "owner@example.com", Incarnation: "owner"}
		for index, seed := range []struct {
			id, dir, folder, main string
			private               bool
		}{
			{"main", "/project", "project", "", false},
			{"worktree", "/home/worktrees/1234567890abcdef/project", "worktree", "/project", false},
			{"private", "/private", "private", "", true},
		} {
			info := session.SessionInfo{ID: seed.id, Directory: seed.dir, FolderID: seed.folder, WorktreeOf: seed.main,
				Harness: "codex", Mode: "dev", Transport: "acp", LastUsed: at.Add(time.Minute), StartedAt: at.Add(time.Minute + time.Duration(index)*time.Millisecond),
				StartedBy: actor, AccountPrivate: seed.private, Title: seed.id}
			if err := session.UpsertSession(t.Context(), db.DB, info); err != nil {
				t.Fatal(err)
			}
			wp14Exec(t, db, "UPDATE sessions SET turns=1,input_tokens=17,cost_micros=-1,last_event_at=? WHERE id=?", at.Add(2*time.Minute).UnixNano(), seed.id)
		}
		wp14Exec(t, db, "INSERT INTO usage_hourly(hour,node_id,harness,folder_id,model,turns,input_tokens) VALUES(?,'wp14-node','codex','worktree','model',1,17)", at.Unix())
		wp14Exec(t, db, "INSERT INTO limit_samples(hour,node_id,harness,window_id,used_percent,reset_at) VALUES(?,'wp14-node','codex','primary',12.5,?)", at.Unix(), at.Add(time.Hour).Unix())
		for _, node := range []string{"wp14-node", "wp14-offline"} {
			wp14Exec(t, db, "INSERT INTO limits(node_id,harness,snapshot,collected_at) VALUES(?,'codex',?,?)", node,
				fmt.Sprintf("{\"harness\":\"codex\",\"state\":\"available\",\"observed_at\":%q,\"windows\":[{\"id\":\"primary\",\"label\":\"Primary\",\"used_percent\":12.5}]}", at.UTC().Format(time.RFC3339)), time.Now().UnixMilli())
		}
		if record {
			seed = []string{"UPDATE local_node SET node_id='wp14-node' WHERE id=1"}
			for _, table := range []struct{ name, fields string }{
				{"users", "email,role,incarnation"},
				{"sessions", "id,node_id,name,title,directory,folder_id,worktree_of,harness,mode,transport,last_used,started_at,started_by,owner_email,account_private,turns,input_tokens,cost_micros,last_event_at"},
				{"usage_hourly", "hour,node_id,harness,folder_id,model,turns,input_tokens"},
				{"limit_samples", "hour,node_id,harness,window_id,used_percent,reset_at"},
				{"limits", "node_id,harness,snapshot"},
			} {
				seed = append(seed, goParitySeedRows(t, db.Reader, table.name, table.fields)...)
			}
			for _, user := range []string{"owner", "member"} {
				hash := sha256.Sum256([]byte(user))
				seed = append(seed, fmt.Sprintf("INSERT INTO auth_sessions(token_hash,email,created_at,expires_at) VALUES(x'%x','%s@example.com',1,9000000000000)", hash, user))
			}
			seed = append(seed, "UPDATE limits SET collected_at=unixepoch('now')*1000")
		}
	})
	usage := fmt.Sprintf("/api/usage?from=%d&to=%d", at.Unix(), at.Add(time.Hour).Unix())
	type observation struct {
		Path   string         `json:"path"`
		User   string         `json:"user"`
		Status int            `json:"status"`
		Value  map[string]any `json:"value"`
	}
	var observations []observation
	for _, request := range []struct {
		path, user string
		status     int
	}{
		{usage, "owner", 200}, {usage, "member", 200}, {usage, "", 401},
		{"/api/usage?from=1&to=2", "owner", 200}, {"/api/usage?from=2&to=1", "owner", 400},
		{"/api/usage?from=1&to=8640002", "owner", 400},
		{"/api/limits", "owner", 200}, {"/api/limits?node=wp14-offline", "owner", 502},
		{"/api/node/update", "owner", 200},
	} {
		want := wp14Call(t, hosts[0], "GET", request.path, request.user, "", request.status)
		got := wp14Call(t, hosts[1], "GET", request.path, request.user, "", request.status)
		if !reflect.DeepEqual(got, want) {
			t.Fatalf("%s as %s\nGo: %#v\nRust: %#v", request.path, request.user, want, got)
		}
		if record {
			observations = append(observations, observation{request.path, request.user, request.status, want})
		}
		if request.path == usage && request.user == "member" {
			if len(got["sessions"].([]any)) != 2 || got["hourly"].([]any)[0].(map[string]any)["folder_id"] != "project" {
				t.Fatalf("member's usage scopes sessions and attributes the worktree: %#v", got)
			}
		}
	}
	recordGoParity(t, "usage.json", map[string]any{"sql": seed, "requests": observations})
}

func TestRustPushGoParity(t *testing.T) {
	rustHost(t)
	if os.Getenv("AGENTPACK_RUST_DB") == "" {
		t.Skip("set AGENTPACK_RUST_DB to the DB dylib")
	}
	receiver, err := ecdh.P256().GenerateKey(rand.Reader)
	if err != nil {
		t.Fatal(err)
	}
	auth := []byte("0123456789abcdef")
	type packet struct {
		body    []byte
		headers http.Header
	}
	received := make(chan packet, 2)
	wp14TLS(t, http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Method != "POST" || r.URL.Path != "/device" {
			http.NotFound(w, r)
			return
		}
		data, err := io.ReadAll(io.LimitReader(r.Body, 4097))
		if err != nil {
			t.Error(err)
			w.WriteHeader(400)
			return
		}
		received <- packet{data, r.Header.Clone()}
		w.WriteHeader(201)
	}))
	hosts := wp14GatewayPair(t, false, nil)
	endpoint := "https://fcm.googleapis.com/device"
	enc := base64.RawURLEncoding.EncodeToString
	subscription := fmt.Sprintf("{\"endpoint\":%q,\"keys\":{\"p256dh\":%q,\"auth\":%q}}", endpoint, enc(receiver.PublicKey().Bytes()), enc(auth))
	device := fmt.Sprintf("{\"endpoint\":%q}", endpoint)
	var want map[string]any
	for lane, host := range hosts {
		key := wp14Call(t, host, "GET", "/api/push/key", "owner", "", 200)["public_key"].(string)
		if key != wp14Call(t, host, "GET", "/api/push/key", "owner", "", 200)["public_key"] {
			t.Fatal("VAPID key changed")
		}
		wp14Call(t, host, "POST", "/api/push/subscription", "owner", strings.Replace(subscription, "fcm.googleapis.com", "fcm.googleapis.com.test", 1), 400)
		wp14Call(t, host, "POST", "/api/push/subscription", "owner", subscription, 204)
		wp14Call(t, host, "POST", "/api/push/test", "member", device, 404)
		wp14Call(t, host, "POST", "/api/push/test", "owner", device, 204)
		select {
		case packet := <-received:
			if packet.headers.Get("Content-Encoding") != "aes128gcm" || packet.headers.Get("TTL") != "3600" || packet.headers.Get("Urgency") != "high" {
				t.Fatalf("invalid push headers: %#v", packet.headers)
			}
			wp14CheckVAPID(t, key, packet.headers.Get("Authorization"))
			message := wp14Decrypt(t, receiver, auth, packet.body)
			if message["tag"] != "agentpack-test" || message["url"] != "/sessions" {
				t.Fatalf("unexpected push message: %#v", message)
			}
			if want != nil && !reflect.DeepEqual(want, message) {
				t.Fatalf("Go push %#v differs from Rust push %#v", want, message)
			}
			want = message
			if lane == 0 {
				recordGoParity(t, "push.json", []any{map[string]any{
					"endpoint": endpoint, "message": message,
					"provider_headers": map[string]string{"content-encoding": packet.headers.Get("Content-Encoding"), "ttl": packet.headers.Get("TTL"), "urgency": packet.headers.Get("Urgency")},
				}})
			}
		default:
			t.Fatal("push delivery returned before the provider received it")
		}
		wp14Call(t, host, "DELETE", "/api/push/subscription", "member", device, 204)
		wp14Call(t, host, "DELETE", "/api/push/subscription", "owner", device, 204)
		wp14Call(t, host, "POST", "/api/push/test", "owner", device, 404)
	}
}

func TestRustLimitsGoParity(t *testing.T) {
	rustHost(t)
	if runtime.GOOS == "windows" {
		t.Skip("fake native probes in this fixture use POSIX shell")
	}
	libraryDir := os.Getenv("AGENTPACK_RUST_LIMITS_LIBS")
	if libraryDir == "" {
		t.Skip("set AGENTPACK_RUST_LIMITS_LIBS to the directory of harness dylibs")
	}
	const probe = `#!/bin/sh
case "$0" in
*/claude) printf '%s\n' 'Current session: 25% used · resets in 2h' ;;
*/codex) while IFS= read -r line; do
  case "$line" in
  *account/rateLimits/read*) printf '%s\n' '{"id":2,"result":{"rateLimits":{"planType":"pro","primary":{"usedPercent":50,"windowDurationMins":300,"resetsAt":1800000000}}}}'; exit;;
  esac
  done ;;
*/opencode) printf '%s\n' '{"data":{"go":{"rolling":{"percent":15,"resetsAt":1800000000000},"weekly":{"percent":22,"resetsAt":1800000000000},"monthly":{"percent":37,"resetsAt":1800000000000}}}}' ;;
*/grok) while IFS= read -r line; do
  case "$line" in
  *initialize*) printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{}}';;
  *x.ai/billing*) printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"config":{"creditUsagePercent":42,"currentPeriod":{"end":"2027-01-15T00:00:00Z"}},"subscription_tier":"supergrok"}}'; exit;;
  esac
  done ;;
*/agy) printf '%s\n' '{"status":"SUCCESS","command":{"data":{"groups":[{"name":"Gemini","buckets":[{"id":"pro","name":"Pro","remaining_fraction":1},{"id":"flash","name":"Flash","remaining_fraction":0.75,"reset_time":"2027-01-15T00:00:00Z"}]}]}}}' ;;
*/omp) printf '%s\n' '{"reports":[{"provider":"codex","limits":[{"id":"first","label":"First","amount":{"usedFraction":0.625},"window":{"durationMs":18000000,"resetsAt":1800000000000}}]}]}' ;;
*) exit 7;;
esac
`
	bin := t.TempDir()
	for _, name := range []string{"claude", "codex", "opencode", "grok", "agy", "omp"} {
		if err := os.WriteFile(filepath.Join(bin, name), []byte(probe), 0700); err != nil {
			t.Fatal(err)
		}
	}
	t.Setenv("PATH", bin)
	t.Setenv("CURSOR_AUTH_TOKEN", "fixture-cursor-token")
	const cursorPath = "/aiserver.v1.DashboardService/GetCurrentPeriodUsage"
	const cursorResponse = `{"enabled":true,"billingCycleEnd":1800000000000,"planUsage":{"limit":100,"remaining":75,"apiPercentUsed":12.5}}`
	wp14TLS(t, http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Method != "POST" || r.URL.Path != cursorPath || r.Header.Get("Authorization") != "Bearer fixture-cursor-token" {
			http.NotFound(w, r)
			return
		}
		_, _ = io.WriteString(w, cursorResponse)
	}))
	hosts := wp14GatewayPair(t, false, nil, func(home string) {
		pins := map[string]any{}
		for _, harness := range []string{"claude", "cursor", "codex", "opencode", "grok", "agy", "omp"} {
			name := "harness_" + harness
			file := rustParityLibraryName(name)
			bytes, err := os.ReadFile(filepath.Join(libraryDir, file))
			if err != nil {
				t.Fatal(err)
			}
			sha := fmt.Sprintf("%x", sha256.Sum256(bytes))
			path := filepath.Join(home, "agentpack-libs", name, "1.2.3", sha, file)
			if err := os.MkdirAll(filepath.Dir(path), 0700); err != nil {
				t.Fatal(err)
			}
			if err := os.Link(filepath.Join(libraryDir, file), path); err != nil {
				if err := os.WriteFile(path, bytes, 0700); err != nil {
					t.Fatal(err)
				}
			}
			pins[name] = map[string]any{"abi_major": 1, "libraries": []map[string]any{{"name": name, "version": "1.2.3", "sha256": map[string]string{runtime.GOOS + "/" + runtime.GOARCH: sha}}}}
		}
		data, err := json.Marshal(map[string]any{"pins": pins})
		if err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(filepath.Join(home, "libs.lock"), data, 0600); err != nil {
			t.Fatal(err)
		}
	})
	at := time.Now().Truncate(time.Hour)
	var responses [2]map[string]any
	var usage [2]map[string]any
	var requests errgroup.Group
	query := fmt.Sprintf("/api/usage?from=%d&to=%d", at.Unix(), at.Add(2*time.Hour).Unix())
	for index, host := range hosts {
		requests.Go(func() error {
			var err error
			responses[index], err = wp14Request(t.Context(), host, "POST", "/api/limits/refresh?explicit=1", "owner", "", 200)
			if err != nil {
				return err
			}
			usage[index], err = wp14Request(t.Context(), host, "GET", query, "owner", "", 200)
			return err
		})
	}
	if err := requests.Wait(); err != nil {
		t.Fatal(err)
	}
	var want []any
	var sampleWant []any
	for index := range hosts {
		limits := responses[index]["limits"].([]any)
		if len(limits) != 7 {
			t.Fatalf("collect limits from every harness: %#v", limits)
		}
		for _, item := range limits {
			snapshot := item.(map[string]any)
			if snapshot["state"] != "available" || len(snapshot["windows"].([]any)) == 0 {
				t.Fatalf("unexpected probe: %#v", snapshot)
			}
			delete(snapshot, "observed_at")
		}
		if want != nil && !reflect.DeepEqual(want, limits) {
			a, _ := json.Marshal(want)
			b, _ := json.Marshal(limits)
			t.Fatalf("Go limits %s differ from Rust limits %s", a, b)
		}
		want = limits
		samples := usage[index]["samples"].([]any)
		if len(samples) != 11 {
			t.Fatalf("expected 11 saved samples, got %d", len(samples))
		}
		if sampleWant != nil && !reflect.DeepEqual(sampleWant, samples) {
			t.Fatalf("Go samples %#v differ from Rust samples %#v", sampleWant, samples)
		}
		sampleWant = samples
	}
	if goParityFixtureDir(t) != "" {
		recordGoParity(t, "limits.json", []any{map[string]any{"probe": probe, "cursor_path": cursorPath, "cursor_response": cursorResponse, "limits": responses[0]["limits"], "samples": usage[0]["samples"]}})
	}
}

func TestRustUpdateGoParity(t *testing.T) {
	rustHost(t)
	if os.Getenv("AGENTPACK_RUST_DB") == "" {
		t.Skip("set AGENTPACK_RUST_DB to the DB dylib")
	}
	const tag = "v98.1.2"
	const page = "https://github.com/olegpustovit/agentpack/releases/tag/" + tag
	metadata := fmt.Sprintf(`{"tag_name":%q,"html_url":%q}`, tag, page)
	const metadataPath = "/repos/olegpustovit/agentpack/releases/latest"
	const installerPath = "/olegpustovit/agentpack/releases/download/" + tag + "/agentpack-installer."
	var requests atomic.Int64
	downloads := make(chan chan struct{}, 2)
	wp14TLS(t, http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Method == "GET" && strings.HasPrefix(r.URL.Path, installerPath) {
			release := make(chan struct{})
			downloads <- release
			select {
			case <-release:
			case <-r.Context().Done():
			case <-time.After(time.Second):
			}
			w.WriteHeader(http.StatusServiceUnavailable)
			return
		}
		if r.Method != "GET" || r.URL.Path != metadataPath || r.Header.Get("Accept") != "application/vnd.github+json" {
			http.NotFound(w, r)
			return
		}
		requests.Add(1)
		_, _ = io.WriteString(w, metadata)
	}))
	hosts := wp14GatewayPair(t, true, nil)
	for lane, host := range hosts {
		var steps []map[string]any
		call := func(method, path, user string, status int) map[string]any {
			result := wp14Call(t, host, method, path, user, "", status)
			if lane == 0 {
				steps = append(steps, map[string]any{"method": method, "path": path, "user": user, "status": status, "response": result})
			}
			return result
		}
		for range 2 {
			release := call("GET", "/api/version/latest", "owner", 200)
			if release["version"] != "98.1.2" || release["url"] != page {
				t.Fatalf("unexpected latest release: %#v", release)
			}
		}
		status := call("GET", "/api/node/update", "owner", 200)
		if !reflect.DeepEqual(status, map[string]any{"state": "idle", "error": ""}) {
			t.Fatalf("unexpected update status: %#v", status)
		}
		call("POST", "/api/node/update", "member", 403)
		started := call("POST", "/api/node/update", "owner", 200)
		if started["started"] != true || started["version"] != "98.1.2" {
			t.Fatalf("update start: %#v", started)
		}
		var release chan struct{}
		select {
		case release = <-downloads:
		case <-time.After(time.Second):
			t.Fatal("update did not request the version-pinned installer")
		}
		status = call("GET", "/api/node/update", "owner", 200)
		close(release)
		if status["state"] != "running" || status["phase"] != "downloading" {
			t.Fatalf("update download: %#v", status)
		}
		for deadline := time.Now().Add(time.Second); ; {
			status = wp14Call(t, host, "GET", "/api/node/update", "owner", "", 200)
			if status["state"] == "failed" {
				break
			}
			if time.Now().After(deadline) {
				t.Fatalf("update failure did not settle: %#v", status)
			}
		}
		if status["error"] != "could not download the release installer" || status["version"] != "98.1.2" {
			t.Fatalf("update failure: %#v", status)
		}
		if lane == 0 {
			steps = append(steps, map[string]any{"method": "GET", "path": "/api/node/update", "user": "owner", "status": 200, "response": status})
			recordGoParity(t, "update.json", []any{map[string]any{"metadata": metadata, "metadata_path": metadataPath, "installer_path": installerPath, "steps": steps}})
		}
	}
	if requests.Load() != 2 {
		t.Fatalf("want one latest lookup per gateway, got %d", requests.Load())
	}
}

func wp14TLS(t *testing.T, handler http.Handler) {
	t.Helper()
	names := []string{"fcm.googleapis.com", "api.github.com", "api2.cursor.sh", "github.com"}
	key, err := ecdsa.GenerateKey(elliptic.P256(), rand.Reader)
	if err != nil {
		t.Fatal(err)
	}
	now := time.Now()
	template := &x509.Certificate{SerialNumber: big.NewInt(1), IsCA: true, BasicConstraintsValid: true,
		NotBefore: now.Add(-time.Hour), NotAfter: now.Add(time.Hour), KeyUsage: x509.KeyUsageCertSign}
	der, err := x509.CreateCertificate(rand.Reader, template, template, &key.PublicKey, key)
	if err != nil {
		t.Fatal(err)
	}
	certificate, err := x509.ParseCertificate(der)
	if err != nil {
		t.Fatal(err)
	}
	t.Setenv("SSL_CERT_FILE", filepath.Join(t.TempDir(), "ca.pem"))
	if err := os.WriteFile(os.Getenv("SSL_CERT_FILE"), pem.EncodeToMemory(&pem.Block{Type: "CERTIFICATE", Bytes: der}), 0600); err != nil {
		t.Fatal(err)
	}
	leafKey, err := ecdsa.GenerateKey(elliptic.P256(), rand.Reader)
	if err != nil {
		t.Fatal(err)
	}
	leaf := &x509.Certificate{SerialNumber: big.NewInt(2), DNSNames: names, BasicConstraintsValid: true,
		NotBefore: now.Add(-time.Hour), NotAfter: now.Add(time.Hour), KeyUsage: x509.KeyUsageDigitalSignature,
		ExtKeyUsage: []x509.ExtKeyUsage{x509.ExtKeyUsageServerAuth}}
	leafDER, err := x509.CreateCertificate(rand.Reader, leaf, certificate, &leafKey.PublicKey, key)
	if err != nil {
		t.Fatal(err)
	}
	provider := httptest.NewUnstartedServer(handler)
	provider.TLS = &tls.Config{Certificates: []tls.Certificate{{Certificate: [][]byte{leafDER, der}, PrivateKey: leafKey}}}
	provider.StartTLS()
	t.Cleanup(provider.Close)
	address := provider.Listener.Addr().String()
	roots := x509.NewCertPool()
	roots.AddCert(certificate)
	previous := http.DefaultTransport
	goTransport := &http.Transport{TLSClientConfig: &tls.Config{RootCAs: roots}, DialContext: func(ctx context.Context, network, requested string) (net.Conn, error) {
		if requested != "fcm.googleapis.com:443" && requested != "api.github.com:443" && requested != "api2.cursor.sh:443" && requested != "github.com:443" {
			return nil, fmt.Errorf("unexpected upstream %s", requested)
		}
		return (&net.Dialer{}).DialContext(ctx, network, address)
	}}
	http.DefaultTransport = goTransport
	t.Cleanup(func() { http.DefaultTransport = previous; goTransport.CloseIdleConnections() })
	proxy := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Method != "CONNECT" || r.Host != "fcm.googleapis.com:443" && r.Host != "api.github.com:443" && r.Host != "api2.cursor.sh:443" && r.Host != "github.com:443" {
			w.WriteHeader(403)
			return
		}
		upstream, err := net.Dial("tcp", address)
		if err != nil {
			w.WriteHeader(502)
			return
		}
		defer upstream.Close()
		downstream, buffer, err := http.NewResponseController(w).Hijack()
		if err != nil {
			return
		}
		defer downstream.Close()
		_, _ = buffer.WriteString("HTTP/1.1 200 Connection Established\r\n\r\n")
		_ = buffer.Flush()
		done := make(chan struct{})
		go func() { _, _ = io.Copy(upstream, buffer); _ = upstream.Close(); close(done) }()
		_, _ = io.Copy(downstream, upstream)
		_ = downstream.Close()
		<-done
	}))
	t.Cleanup(proxy.Close)
	t.Setenv("HTTPS_PROXY", proxy.URL)
	t.Setenv("https_proxy", proxy.URL)
	t.Setenv("NO_PROXY", "127.0.0.1,localhost")
	t.Setenv("no_proxy", "127.0.0.1,localhost")
}

func wp14CheckVAPID(t *testing.T, key, authorization string) {
	t.Helper()
	prefix, ok := strings.CutPrefix(authorization, "vapid t=")
	token, public64, split := strings.Cut(prefix, ", k=")
	if !ok || !split || public64 != key {
		t.Fatalf("VAPID did not use the subscription's key")
	}
	parts := strings.Split(token, ".")
	if len(parts) != 3 {
		t.Fatal("invalid VAPID token")
	}
	decode := func(s string) []byte {
		b, err := base64.RawURLEncoding.DecodeString(s)
		if err != nil {
			t.Fatal(err)
		}
		return b
	}
	x, y := elliptic.Unmarshal(elliptic.P256(), decode(public64))
	digest := sha256.Sum256([]byte(strings.Join(parts[:2], ".")))
	signature := decode(parts[2])
	if x == nil || len(signature) != 64 || !ecdsa.Verify(&ecdsa.PublicKey{Curve: elliptic.P256(), X: x, Y: y}, digest[:], new(big.Int).SetBytes(signature[:32]), new(big.Int).SetBytes(signature[32:])) {
		t.Fatal("invalid VAPID signature")
	}
	var claims struct {
		Aud, Sub string
		Exp      int64
	}
	if err := json.Unmarshal(decode(parts[1]), &claims); err != nil || claims.Aud != "https://fcm.googleapis.com" || claims.Sub != "https://github.com/olegpustovit/agentpack" || claims.Exp <= time.Now().Unix() || claims.Exp > time.Now().Add(24*time.Hour).Unix() {
		t.Fatalf("invalid VAPID claims: %+v", claims)
	}
}

func wp14Decrypt(t *testing.T, receiver *ecdh.PrivateKey, auth, body []byte) map[string]any {
	t.Helper()
	if len(body) < 103 || body[20] != 65 {
		t.Fatal("invalid encrypted push header")
	}
	sender, err := ecdh.P256().NewPublicKey(body[21:86])
	if err != nil {
		t.Fatal(err)
	}
	shared, err := receiver.ECDH(sender)
	if err != nil {
		t.Fatal(err)
	}
	info := bytes.Join([][]byte{[]byte("WebPush: info\x00"), receiver.PublicKey().Bytes(), sender.Bytes()}, nil)
	ikm, err := hkdf.Key(sha256.New, shared, auth, string(info), 32)
	if err != nil {
		t.Fatal(err)
	}
	key, err := hkdf.Key(sha256.New, ikm, body[:16], "Content-Encoding: aes128gcm\x00", 16)
	if err != nil {
		t.Fatal(err)
	}
	nonce, err := hkdf.Key(sha256.New, ikm, body[:16], "Content-Encoding: nonce\x00", 12)
	if err != nil {
		t.Fatal(err)
	}
	block, err := aes.NewCipher(key)
	if err != nil {
		t.Fatal(err)
	}
	gcm, err := cipher.NewGCM(block)
	if err != nil {
		t.Fatal(err)
	}
	plain, err := gcm.Open(nil, nonce, body[86:], nil)
	if err != nil {
		t.Fatal(err)
	}
	plain = bytes.TrimRight(plain, "\x00")
	if len(plain) == 0 || plain[len(plain)-1] != 2 {
		t.Fatal("missing last-record delimiter")
	}
	var result map[string]any
	if err := json.Unmarshal(plain[:len(plain)-1], &result); err != nil {
		t.Fatal(err)
	}
	return result
}
