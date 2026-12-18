package integration

import (
	"bufio"
	"context"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strings"
	"testing"
	"time"

	"github.com/gorilla/websocket"
	"github.com/olegpustovit/agentpack/internal/cli"
	"github.com/olegpustovit/agentpack/internal/gateway"
	"github.com/olegpustovit/agentpack/internal/gateway/mesh"
	"github.com/olegpustovit/agentpack/internal/manifest"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state"
)

func startParityWorker(t *testing.T, home, binary string, launch network.WorkerLaunch) string {
	t.Helper()
	if binary != "" {
		t.Setenv("AGENTPACK_HOME", home)
		id, err := network.StartWorker(t.Context(), home, binary, launch)
		if err != nil {
			t.Fatal(err)
		}
		return id
	}
	ctx, cancel := context.WithCancel(t.Context())
	ready := make(chan string, 1)
	done := make(chan struct{})
	var err error
	go func() {
		defer close(done)
		_, err = network.RunWorker(ctx, home, "fixture", launch, func(id string) error { ready <- id; return nil })
	}()
	t.Cleanup(func() {
		cancel()
		select {
		case <-done:
		case <-time.After(2 * time.Second):
			t.Error("Go worker did not exit")
		}
	})
	select {
	case id := <-ready:
		return id
	case <-done:
		t.Fatal(err)
	case <-time.After(2 * time.Second):
		t.Fatal("worker startup timed out")
	}
	return ""
}

func TestRustWorkerSignalGoParity(t *testing.T) {
	host := rustHost(t)
	t.Setenv("AGENTPACK_HOME", t.TempDir())
	runner := cli.NewRunner()
	runner.Stdout, runner.Stderr = io.Discard, io.Discard
	var observations []goParityCommand
	for _, pid := range []string{"0", "+1", "4294967296", "4294967294"} {
		args := []string{"session-signal", pid}
		want, _ := runner.Execute(t.Context(), args)
		observations = append(observations, goParityCommand{Args: args, ExitCode: want})
		cmd := exec.CommandContext(t.Context(), host, args...)
		if err := cmd.Run(); cmd.ProcessState == nil || cmd.ProcessState.ExitCode() != want || want == 0 {
			t.Fatalf("pid %s: Rust %v, Go status %d", pid, err, want)
		}
	}
	recordGoParity(t, "commands.json", observations)
}

func TestRustWorkerTerminalGoParity(t *testing.T) {
	host := rustHost(t)
	library := os.Getenv("AGENTPACK_RUST_DB")
	if library == "" {
		t.Skip("set AGENTPACK_RUST_DB to the real DB dylib")
	}
	root := t.TempDir()
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	t.Setenv("AGENTPACK_PUBLIC_URL", "")
	t.Setenv("XDG_CONFIG_HOME", filepath.Join(root, "config"))
	goHome, rustHome := filepath.Join(root, "go"), filepath.Join(root, "rust")
	seedWorkerCancellation(t, goHome)
	recording := goParityFixtureDir(t) != ""
	var observations []goParityHTTP
	var seed []string
	if recording {
		store := openCrewThreadStore(t, goHome)
		seed = goParitySeedRows(t, store.DB, "sessions", "id,node_id,harness,transport,started_by,account_private,archived_at")
	}
	var source map[string]any
	binary := installBrowserParity(t, root, host, library)
	if runtime.GOOS == "windows" {
		testConPTY(t, goHome, binary)
		return
	}
	if err := os.Mkdir(rustHome, 0700); err != nil {
		t.Fatal(err)
	}
	copyParityFile(t, filepath.Join(goHome, "state.db"), filepath.Join(rustHome, "state.db"), 0600)
	rustGateway, _, _ := startManagedRust(t, binary, rustHome)
	// Keep both gateways in the same fixture without a second TestMain build.
	socket, only := mesh.Tailscale.Socket, mesh.Tailscale.UseSocketOnly
	mesh.Tailscale.Socket, mesh.Tailscale.UseSocketOnly = filepath.Join(root, "offline.sock"), true
	ctx, cancel := context.WithCancel(t.Context())
	defer cancel()
	done := make(chan error, 1)
	go func() {
		done <- gateway.ServeGateway(ctx, gateway.GatewayOptions{Home: goHome, Address: "127.0.0.1:0", Version: "fixture"})
	}()
	t.Cleanup(func() {
		if err := <-done; err != nil {
			t.Error(err)
		}
		mesh.Tailscale.Socket, mesh.Tailscale.UseSocketOnly = socket, only
	})
	if err := gateway.WaitForGateway(ctx, goHome); err != nil {
		t.Fatal(err)
	}
	goGateway, err := network.LoadNode(goHome)
	if err != nil {
		t.Fatal(err)
	}
	for _, lane := range []struct {
		name, home, binary string
		gateway            network.NodeRecord
	}{{"RustWorker", goHome, binary, goGateway}, {"GoWorker", rustHome, "", rustGateway}} {
		t.Run(lane.name, func(t *testing.T) {
			owner := session.Actor{Kind: "browser", User: "owner@example.com", Incarnation: "owner-fixture"}
			launch := network.WorkerLaunch{Program: "/bin/sh", Arguments: []string{"-c", "printf 'ready\n'; exec cat"}, Directory: root, Transport: "shell", Rows: 24, Columns: 80, Session: session.SessionInfo{Harness: "shell", Transport: "shell", ParentID: cancelFixtureID, Directory: root, StartedBy: &owner}}

			actual := recording && lane.binary == ""
			states := make(map[string]session.TerminalState)
			var auth []goParityHTTP
			id := startParityWorker(t, lane.home, lane.binary, launch)
			stopped := false
			defer func() {
				if !stopped {
					_ = network.StopWorker(context.Background(), lane.home, id)
				}
			}()
			rec, err := network.ReadWorkerRecord(lane.home, id)
			if err != nil {
				t.Fatal(err)
			}
			origin := "http://" + lane.gateway.Address
			call := func(who, method, path, body string, status int) string {
				t.Helper()
				r, err := http.NewRequestWithContext(t.Context(), method, origin+"/api/sessions/"+path, strings.NewReader(body))
				if err != nil {
					t.Fatal(err)
				}
				r.Header.Set("Origin", origin)
				r.AddCookie(&http.Cookie{Name: "agentpack_session", Value: who})
				res, err := (&http.Client{Timeout: 2 * time.Second}).Do(r)
				if err != nil {
					t.Fatal(err)
				}
				defer res.Body.Close()
				data, err := io.ReadAll(res.Body)
				if err != nil || res.StatusCode != status {
					t.Fatalf("%s: %d %q %v", path, res.StatusCode, data, err)
				}
				if recording && lane.binary != "" {
					step := goParityHTTP{Method: method, Path: "/api/sessions/" + strings.ReplaceAll(path, id, "$SESSION"), Input: body, Status: res.StatusCode,
						Request: map[string]string{"Origin": "$ORIGIN", "Cookie": "agentpack_session=" + who}, Headers: []string{res.Header.Get("Content-Type")}}
					if status >= 400 || method == http.MethodPost && strings.HasSuffix(path, "/input") {
						step.Body = []string{string(data)}
					}
					observations = append(observations, step)
				}
				return string(data)
			}
			for _, status := range []int{401, 403} {
				r, _ := http.NewRequestWithContext(t.Context(), "GET", "http://"+rec.Address+"/state", nil)
				if status == 403 {
					r.Header.Set("Origin", origin)
					r.Header.Set("Authorization", "Bearer "+rec.Secret)
				}
				resp, err := http.DefaultClient.Do(r)
				if err != nil {
					t.Fatal(err)
				}
				resp.Body.Close()
				if resp.StatusCode != status {
					t.Fatal(resp.StatusCode)
				}
				if actual {
					step := goParityHTTP{Method: "GET", Path: "/state", Status: resp.StatusCode, Headers: []string{}, Body: []string{}}
					if status == 403 {
						step.Request = map[string]string{"Origin": "$GATEWAY_ORIGIN", "Authorization": "Bearer $WORKER_TOKEN"}
					}
					auth = append(auth, step)
				}
			}
			state, err := network.SessionState(t.Context(), rec)
			if err != nil || !state.Interactive || state.ExitCode != -1 || !state.Running || state.Rows != 24 || state.Columns != 80 {
				t.Fatal(state, err)
			}
			if actual {
				states["initial"] = state
			}
			if !strings.Contains(call("owner", "GET", cancelFixtureID+"/shells", "", 200), id) {
				t.Fatal("child missing")
			}
			call("member", "GET", id+"/output", "", 403)
			call("member", "POST", id+"/input", "xx", 403)
			dial := func(since int) *websocket.Conn {
				t.Helper()
				header := http.Header{"Origin": {origin}, "Cookie": {"agentpack_session=owner"}}
				conn, resp, err := websocket.DefaultDialer.DialContext(t.Context(), fmt.Sprintf("ws://%s/api/sessions/%s/terminal?since=%d", lane.gateway.Address, id, since), header)
				if err != nil {
					if resp != nil {
						data, _ := io.ReadAll(resp.Body)
						t.Log(resp.StatusCode, string(data))
					}
					t.Fatal(err)
				}
				t.Cleanup(func() { conn.Close() })
				_ = conn.SetReadDeadline(time.Now().Add(2 * time.Second))
				return conn
			}
			ws := dial(0)
			seen := ""
			notice := func(kind string) network.TerminalNotice {
				t.Helper()
				for {
					typ, body, err := ws.ReadMessage()
					if err != nil {
						t.Fatal(kind, err)
					}
					if typ == websocket.BinaryMessage {
						seen += string(body)
						if kind == "data" && strings.Contains(seen, "marker") || kind == "binary" && strings.Contains(seen, "key-press") {
							return network.TerminalNotice{}
						}
						continue
					}
					var msg network.TerminalNotice
					if err := json.Unmarshal(body, &msg); err != nil || msg.Error != "" {
						t.Fatal(msg, err)
					}
					if msg.Type == kind {
						return msg
					}
				}
			}
			notice("attached")
			notice("replay_complete")
			if err := ws.WriteJSON(network.TerminalControl{Action: "resize", Rows: 40, Columns: 90}); err != nil {
				t.Fatal(err)
			}
			for {
				resized := notice("state").State
				if resized.Rows == 40 {
					if actual {
						states["resized"] = resized
					}
					break
				}
			}
			if err := ws.WriteMessage(websocket.BinaryMessage, []byte("key-press\n")); err != nil {
				t.Fatal(err)
			}
			notice("binary")
			if !strings.Contains(call("owner", "POST", id+"/input", "marker\n", 200), "accepted") {
				t.Fatal("input rejected")
			}
			notice("data")
			var out network.TerminalOutput
			if err := json.Unmarshal([]byte(call("owner", "GET", id+"/output?tail=32768", "", 200)), &out); err != nil || !strings.Contains(out.Output, "marker") || out.State.Columns != 90 {
				t.Fatal(out, err)
			}
			call("owner", "GET", id+"/output?limit=32769", "", 400)
			ws.Close()
			ws = dial(int(out.NextOffset))
			if n := notice("attached"); n.Offset != out.NextOffset {
				t.Fatal(n)
			}
			notice("replay_complete")
			if err := network.ReportAgentState(t.Context(), lane.home, id, "working", ""); err != nil {
				t.Fatal(err)
			}
			if deferred, err := network.RestartWorkerWhenIdle(t.Context(), lane.home, id, "restart-when-idle-terminal"); err != nil || !deferred {
				t.Fatal(deferred, err)
			}
			if err := network.ReportAgentState(t.Context(), lane.home, id, "idle", ""); err != nil {
				t.Fatal(err)
			}
			restarting := notice("ended").State
			if !restarting.Restarting {
				t.Fatal("missing restart notice")
			}
			if actual {
				states["restarting"] = restarting
			}
			ws.Close()
			wait, stop := context.WithTimeout(t.Context(), time.Second)
			defer stop()
			for {
				s, err := network.SessionState(wait, rec)
				if err != nil {
					t.Fatal(err)
				}
				if s.Running && !s.Restarting {
					if s.Rows != 40 {
						t.Fatal(s)
					}
					if actual {
						states["restarted"] = s
					}
					break
				}
			}
			if err := network.RestartWorker(t.Context(), lane.home, id, "restart-terminal-123"); err != nil {
				t.Fatal(err)
			}
			ws = dial(0)
			notice("attached")
			notice("replay_complete")
			if err := network.RestartWorker(t.Context(), lane.home, id, "restart-terminal-123"); err != nil {
				t.Fatal(err)
			}
			call("owner", "POST", id+"/detach-shell", "", 200)
			if strings.Contains(call("owner", "GET", cancelFixtureID+"/shells", "", 200), id) {
				t.Fatal("shell still attached")
			}
			if err := network.StopWorker(t.Context(), lane.home, id); err != nil {
				t.Fatal(err)
			}
			stopped = true
			ended := notice("ended")
			if ended.State.Running || ended.State.Restarting {
				t.Fatal(ended)
			}
			if actual {
				states["ended"] = ended.State
				source = map[string]any{"program": launch.Program, "arguments": launch.Arguments, "auth": auth, "states": states, "output_markers": []string{"ready", "key-press", "marker"}}
			}
		})
	}
	if recording && !t.Failed() {
		source["http"] = observations
		source["sql"] = seed
		recordGoParity(t, "terminal.json", source)
	}

}

func testConPTY(t *testing.T, home, binary string) {
	launch := network.WorkerLaunch{Program: filepath.Join(os.Getenv("SystemRoot"), "System32", "cmd.exe"), Arguments: []string{"/Q", "/K", "echo conpty-ready"}, Directory: home, Transport: "shell", Rows: 24, Columns: 80, Session: session.SessionInfo{Harness: "shell", Transport: "shell", Directory: home}}
	for _, worker := range []string{binary, ""} {
		id := startParityWorker(t, home, worker, launch)
		rec, err := network.ReadWorkerRecord(home, id)
		if err != nil {
			t.Fatal(err)
		}
		defer network.StopWorker(context.Background(), home, id)
		conn, err := network.AttachWorker(t.Context(), rec, true, 0)
		if err != nil {
			t.Fatal(err)
		}
		defer conn.Close()
		conn.SetReadDeadline(time.Now().Add(2 * time.Second))
		var out string
		for !strings.Contains(out, "conpty-ready") {
			kind, data, err := conn.ReadMessage()
			if err != nil {
				t.Fatal(err)
			}
			if kind == websocket.BinaryMessage {
				out += string(data)
			}
		}
	}
}

func TestRustWorkerAppGoParity(t *testing.T) {
	host := rustHost(t)
	lib := os.Getenv("AGENTPACK_RUST_DB")
	if lib == "" {
		t.Skip("set AGENTPACK_RUST_DB")
	}
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	binary := installBrowserParity(t, t.TempDir(), host, lib)
	for _, worker := range []string{binary, ""} {
		home := t.TempDir()
		db := openCrewThreadStore(t, home)
		node, err := db.NodeID(t.Context())
		if err != nil {
			t.Fatal(err)
		}
		app := network.AppLaunch{RunID: network.NewSessionID(), Checkout: t.TempDir(), Spec: manifest.AppSpec{Run: "echo app-started; exec /bin/cat"}}
		if runtime.GOOS == "windows" {
			app.Spec.Run = "echo app-started; Start-Sleep 30"
		}
		if _, err := app.CheckFolders(); err != nil {
			t.Fatal(err)
		}
		row := state.AppInstance{NodeID: node, Directory: app.Checkout, ProjectKey: "fixture", RunID: app.RunID, Name: "sample", State: "preparing", URLPath: "/", AccountID: "owner", StartedAt: time.Now().UnixMilli()}
		if ok, err := db.ClaimApp(t.Context(), row, "request", false); err != nil || !ok {
			t.Fatal(ok, err)
		}
		id := startParityWorker(t, home, worker, network.WorkerLaunch{App: &app})
		rec, err := network.ReadAppWorker(home, id)
		if err != nil {
			t.Fatal(err)
		}
		stopped := false
		defer func() {
			if stopped {
				return
			}
			ctx, cancel := context.WithTimeout(context.Background(), time.Second)
			defer cancel()
			if resp, err := network.WorkerRequest(ctx, rec, "POST", "/stop", ""); err == nil {
				resp.Body.Close()
			}
		}()
		ctx, cancel := context.WithTimeout(t.Context(), 2*time.Second)
		defer cancel()
		var observations []goParityHTTP
		call := func(method, path string, status int) io.ReadCloser {
			t.Helper()
			resp, err := network.WorkerRequest(ctx, rec, method, path, "")
			if err != nil {
				run, _ := db.LocalAppRun(t.Context(), id)
				tail, _ := network.ReadAppLog(home, id, 256)
				t.Fatalf("worker=%q err=%v run=%+v tail=%+v", worker, err, run, tail)
			}
			if resp.StatusCode != status {
				resp.Body.Close()
				t.Fatal(resp.StatusCode)
			}
			observations = append(observations, goParityHTTP{Method: method, Path: path, Status: resp.StatusCode})
			return resp.Body
		}
		call("GET", "/state", 204).Close()
		stream := call("GET", "/logs?follow=1", 200)
		defer stream.Close()
		lines := bufio.NewScanner(stream)
		for lines.Scan() && !strings.Contains(lines.Text(), "app-started") {
		}
		if !strings.Contains(lines.Text(), "app-started") {
			t.Fatal("app log missing", lines.Err())
		}
		body := call("GET", "/logs?max_bytes=12", 200)
		var tail network.AppLogTail
		err = json.NewDecoder(body).Decode(&tail)
		body.Close()
		if err != nil || !tail.Truncated || tail.Text != "app-started\n" {
			t.Fatal(tail, err)
		}
		call("POST", "/stop", 204).Close()
		stopped = true
		run, err := db.LocalAppRun(ctx, id)
		if err != nil || run.State != "stopped" || run.Port == 0 {
			t.Fatal(run, err)
		}
		saved, err := network.ReadAppLog(home, id, 12)
		if err != nil || saved.Text != tail.Text {
			t.Fatal(saved, err)
		}
		if worker == "" {
			tail.RunID = ""
			recordGoParity(t, "app.json", map[string]any{"command": app.Spec.Run, "steps": observations,
				"stream_marker": "app-started", "tail": tail, "saved_text": saved.Text, "state": run.State})
		}
	}
}
