package integration

import (
	"bufio"
	"bytes"
	"context"
	"encoding/json"
	"net/http"
	"net/url"
	"os"
	"os/exec"
	"path/filepath"
	"reflect"
	"runtime"
	"strings"
	"syscall"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/gateway"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/state"
)

func TestRustProjectAppWorkersGoParity(t *testing.T) {
	root, goHome, rustHome, host, db := projectParityHomes(t)
	if runtime.GOOS == "windows" {
		t.Skip("requires POSIX app workers")
	}
	rust := installBrowserParity(t, root, host, db)
	recorder := newProjectCutoverRecorder(t, root)
	checkout := filepath.Join(root, "apps-checkout")
	if err := os.Mkdir(checkout, 0700); err != nil {
		t.Fatal(err)
	}
	const manifest = "[dependencies]\n"
	if err := os.WriteFile(filepath.Join(checkout, "agentpack.toml"), []byte(manifest), 0600); err != nil {
		t.Fatal(err)
	}
	t.Setenv("AGENTPACK_IMPL_PM", "go")
	t.Setenv("AGENTPACK_IMPL_SECRETS", "go")
	localRun, remoteRun := network.NewSessionID(), network.NewSessionID()
	started := time.Now().Add(-2 * time.Minute).UnixMilli()
	const apps = "/api/projects/apps"
	const remote = "offline-app-fixture"
	query := "?directory=" + url.QueryEscape(checkout)
	requestBody := func(fields map[string]any) string {
		if fields == nil {
			fields = map[string]any{}
		}
		fields["directory"] = checkout
		body, err := json.Marshal(fields)
		if err != nil {
			t.Fatal(err)
		}
		return string(body)
	}
	client := &http.Client{Timeout: 8 * time.Second}
	t.Cleanup(client.CloseIdleConnections)
	views := map[string]any{}
	for _, lane := range []struct{ name, binary, home string }{{"go", CompiledGoCLI(t), goHome}, {"rust", rust, rustHome}} {
		t.Run(lane.name, func(t *testing.T) {
			store, err := state.Open(lane.home)
			if err != nil {
				t.Fatal(err)
			}
			defer store.Close()
			row := state.AppInstance{NodeID: "projects-node", Directory: checkout, Name: "lost", ProjectKey: "fixture", RunID: localRun, State: "running", AccountID: "owner-fixture", StartedAt: started}
			if ok, err := store.ClaimApp(t.Context(), row, "", false); err != nil || !ok {
				t.Fatalf("claim lost run: %v, %v", ok, err)
			}
			dir := filepath.Join(lane.home, "network", "apps", localRun)
			if err := os.MkdirAll(dir, 0700); err != nil {
				t.Fatal(err)
			}
			if err := os.WriteFile(filepath.Join(dir, "tail.json"), []byte("{\"text\":\"safe tail\",\"truncated\":false}"), 0600); err != nil {
				t.Fatal(err)
			}
			if err := os.WriteFile(filepath.Join(dir, "ports.json"), []byte("[12345]"), 0600); err != nil {
				t.Fatal(err)
			}
			if _, err := store.DB.Exec("INSERT INTO registry_peers(node_id,mesh) VALUES(?,1)", remote); err != nil {
				t.Fatal(err)
			}
			if _, err := store.DB.Exec("INSERT INTO app_instances(node_id,directory,name,project_key,run_id,account_id,state,url_path,port,started_at,updated_at) VALUES(?,?, 'offline','fixture',?,'owner-fixture','running','/',12345,?,?)", remote, checkout, remoteRun, started, started); err != nil {
				t.Fatal(err)
			}

			if lane.name == "go" && recorder != nil {
				recordGoParity(t, "files.json", []map[string]string{{"manifest": manifest, "tail": "{\"text\":\"safe tail\",\"truncated\":false}", "ports": "[12345]", "local_run": localRun}})
				seed := goParitySeedRows(t, store.DB, "app_instances", "node_id,directory,name,project_key,run_id,account_id,state,url_path,port,started_at,updated_at")
				for i := range seed {
					seed[i] = strings.ReplaceAll(seed[i], root, "$ROOT")
				}
				recordGoParity(t, "app-seed.json", seed)
			}
			base := startProjectCommandGateway(t, lane.binary, lane.home, filepath.Join(root, "offline.sock"))
			request := func(method, path, body string, status int) map[string]any {
				t.Helper()
				result := projectParityRequest(t, client, base, method, apps+path, body, "owner", "")
				view, ok := result.body.(map[string]any)
				if result.code != status || !ok {
					t.Fatalf("%s %s: got %+v, want %d and an app object", method, path, result, status)
				}
				if lane.name == "go" && recorder != nil {
					var fields []string
					var binds map[string]string
					switch {
					case strings.Contains(path, "&node="):
						fields = []string{""}
					case strings.HasPrefix(path, "/lost/instance"):
						fields = []string{"error_code", "state", "listening_ports"}
					case strings.HasPrefix(path, "/lost/logs"):
						fields = []string{"text"}
					case path == "/demo/start" && status == 202:
						fields = []string{"run_id"}
						if len(recorder.steps) == 4 {
							binds = map[string]string{"run_id": "$RUN"}
						}
					case strings.HasPrefix(path, "/demo/instance") && status == 200:
						fields = []string{"run_id"}
					case path == "/demo/stop":
						fields = []string{"run_id", "state"}
					case strings.HasPrefix(path, "/demo/logs"):
						fields = []string{"run_id", "text", "truncated"}
					}
					recorder.observe(t, method, apps+path, body, result, binds, fields...)
				}
				return view
			}
			offline := request("GET", query+"&node="+remote, "", 200)
			view := offline["apps"].([]any)[0].(map[string]any)["instance"].(map[string]any)
			if offline["source"] != "snapshot" || view["run_id"] != nil || view["url"] != nil || view["state"] != "running" {
				t.Fatalf("offline copy: %+v", offline)
			}
			views[lane.name] = offline
			old := request("GET", "/lost/instance"+query, "", 200)
			if old["error_code"] != "worker_lost" || old["state"] != "failed" || !reflect.DeepEqual(old["listening_ports"], []any{float64(12345)}) {
				t.Fatalf("lost run: %+v", old)
			}
			if tail := request("GET", "/lost/logs"+query, "", 200); tail["text"] != "safe tail" {
				t.Fatalf("saved lost tail: %+v", tail)
			}
			request("PUT", "/demo", requestBody(map[string]any{"app": map[string]any{"run": "printf 'app-ready\\n'; exec cat"}}), 200)
			body := requestBody(map[string]any{"request_id": "fixture-start"})
			start := request("POST", "/demo/start", body, 202)
			defer func() {
				projectParityRequest(t, client, base, "POST", apps+"/demo/stop", requestBody(nil), "owner", "")
			}()
			run := start["run_id"]
			if run == "" || run == nil || request("POST", "/demo/start", body, 202)["run_id"] != run {
				t.Fatal("start replay changed the run")
			}
			request("POST", "/demo/start", requestBody(map[string]any{"request_id": "fixture-start", "restart": true}), 409)
			request("GET", "/demo/instance"+query+"&run_id=superseded", "", 409)
			if got := request("GET", "/demo/instance"+query, "", 200); got["run_id"] != run {
				t.Fatalf("instance run mismatch: %+v", got)
			}
			req, err := http.NewRequestWithContext(t.Context(), "GET", base+apps+"/demo/logs"+query+"&follow=1", nil)
			if err != nil {
				t.Fatal(err)
			}
			req.AddCookie(&http.Cookie{Name: "agentpack_session", Value: "owner"})
			stream, err := client.Do(req)
			if err != nil {
				t.Fatal(err)
			}
			defer stream.Body.Close()
			if stream.StatusCode != 200 || stream.Header.Get("Content-Type") != "text/event-stream" || stream.Header.Get("Cache-Control") != "no-store" {
				t.Fatalf("invalid log stream: %s %v", stream.Status, stream.Header)
			}
			scan := bufio.NewScanner(stream.Body)
			for scan.Scan() && !strings.Contains(scan.Text(), "app-ready") {
			}
			if !strings.Contains(scan.Text(), "app-ready") {
				t.Fatalf("live app output: %v", scan.Err())
			}
			if lane.name == "go" {
				recordGoParity(t, "stream.json", []map[string]string{{"content_type": stream.Header.Get("Content-Type"), "cache_control": stream.Header.Get("Cache-Control"), "line_contains": "app-ready"}})
			}
			if stopped := request("POST", "/demo/stop", requestBody(nil), 200); stopped["run_id"] != run || stopped["state"] != "stopped" {
				t.Fatalf("stopped instance: %+v", stopped)
			}
			if tail := request("GET", "/demo/logs"+query+"&max_bytes=10", "", 200); tail["run_id"] != run || tail["text"] != "app-ready\n" || tail["truncated"] != true {
				t.Fatalf("stopped log tail: %+v", tail)
			}
		})
	}
	if !reflect.DeepEqual(views["go"], views["rust"]) {
		t.Fatalf("offline app metadata differs: %+v", views)
	}
}

func startProjectCommandGateway(t *testing.T, binary, home, socket string) string {
	t.Helper()
	ctx, cancel := context.WithCancel(t.Context())
	command := exec.CommandContext(ctx, binary, "gateway", "serve", "--listen", "127.0.0.1:0")
	command.Env = mergeEnv(os.Environ(), map[string]string{"AGENTPACK_HOME": home, "TS_SOCKET": socket}, nil)
	command.Cancel = func() error { return command.Process.Signal(syscall.SIGTERM) }
	command.WaitDelay = 5 * time.Second
	var logs bytes.Buffer
	command.Stderr = &logs
	if err := command.Start(); err != nil {
		cancel()
		t.Fatal(err)
	}
	t.Cleanup(func() { cancel(); _ = command.Wait() })
	ready, stopReady := context.WithTimeout(t.Context(), 5*time.Second)
	defer stopReady()
	if err := gateway.WaitForGateway(ready, home); err != nil {
		t.Fatal(err)
	}
	record, err := network.LoadNode(home)
	if err != nil {
		t.Fatal(err)
	}
	return "http://" + record.Address
}

func requestProjectApp(t *testing.T, client *http.Client, base, method, path, body string, status int) map[string]any {
	t.Helper()
	res := projectParityRequest(t, client, base, method, path, body, "owner", "")
	if res.code != status {
		t.Fatalf("%s %s: got %+v, want %d", method, path, res, status)
	}
	view, ok := res.body.(map[string]any)
	if !ok {
		t.Fatalf("expected app object: %+v", res)
	}
	return view
}
