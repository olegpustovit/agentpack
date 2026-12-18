//go:build linux || darwin

package integration

import (
	"context"
	"encoding/json"
	"errors"
	"io"
	"net/http"
	"os"
	"os/exec"
	"path/filepath"
	"reflect"
	"strings"
	"syscall"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/gateway"
	"github.com/olegpustovit/agentpack/internal/manifest"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state"
)

func TestRustLaunchPresenceGoParity(t *testing.T) {
	isolateRustLaunchFixture(t)
	host := rustHost(t)
	db, pm, claude := os.Getenv("AGENTPACK_RUST_DB"), os.Getenv("AGENTPACK_RUST_PM"), os.Getenv("AGENTPACK_RUST_CLAUDE")
	if db == "" || pm == "" || claude == "" {
		t.Skip("set AGENTPACK_RUST_DB, AGENTPACK_RUST_PM, and AGENTPACK_RUST_CLAUDE")
	}
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	t.Setenv("AGENTPACK_PUBLIC_URL", "")
	t.Setenv("AGENTPACK_SESSION_WORKER", "")
	t.Setenv("AGENTPACK_STAGING_ROOT", t.TempDir())
	root := t.TempDir()
	binary := installBrowserParity(t, root, host, db)
	appendLaunchLibrary(t, binary, "pm", pm)
	appendLaunchLibrary(t, binary, "harness_claude", claude)
	goHome, rustHome := filepath.Join(root, "go"), filepath.Join(root, "rust")
	seedLifecycleState(t, goHome, "presence-node")
	if err := os.Mkdir(rustHome, 0700); err != nil {
		t.Fatal(err)
	}
	copyParityFile(t, filepath.Join(goHome, "state.db"), filepath.Join(rustHome, "state.db"), 0600)
	server := exec.CommandContext(t.Context(), os.Args[0], "-test.run=^TestRustGatewayLifecycleGoParity$")
	server.Env = append(os.Environ(), lifecycleGoFixture+"="+goHome, "AGENTPACK_HOME="+goHome)
	server.Stderr = os.Stderr
	if err := server.Start(); err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = server.Process.Kill(); _ = server.Wait() })
	if err := gateway.WaitForGateway(t.Context(), goHome); err != nil {
		t.Fatal(err)
	}
	startManagedRust(t, binary, rustHome)
	if err := gateway.WaitForGateway(t.Context(), rustHome); err != nil {
		t.Fatal(err)
	}
	workspace, err := filepath.EvalSymlinks(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	if err := manifest.WriteStub(workspace, "presence", "1.0.0"); err != nil {
		t.Fatal(err)
	}
	fake := filepath.Join(root, "claude")
	const launcherScript = "#!/bin/sh\nexec /bin/sleep 30\n"
	if err := os.WriteFile(fake, []byte(launcherScript), 0700); err != nil {
		t.Fatal(err)
	}
	t.Setenv("CLAUDE_CODE_PATH", fake)
	child := exec.CommandContext(t.Context(), fake)
	if err := child.Start(); err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = child.Process.Kill(); _ = child.Wait() })
	t.Run("go_launch_rust_gateway", func(t *testing.T) {
		end, err := gateway.RegisterPresence(rustHome, "fixture", session.SessionInfo{
			Directory: workspace, DefinitionRoot: workspace, Harness: "claude", Mode: "default",
		}, child.Process)
		if err != nil {
			t.Fatal(err)
		}
		t.Cleanup(end)
		worker := activePresence(t, rustHome)
		row := storedPresence(t, rustHome, worker.ID)
		if row.Directory != workspace || row.Harness != "claude" || row.Mode != "default" || !row.State.Running {
			t.Fatalf("Rust gateway stored a different Go launch: %+v", row)
		}
		end()
		if row := storedPresence(t, rustHome, worker.ID); row.State.Running || row.EndedAt.IsZero() {
			t.Fatalf("Rust gateway kept the finished Go launch active: %+v", row)
		}
	})
	end, err := gateway.RegisterPresence(goHome, "fixture", session.SessionInfo{Directory: workspace, DefinitionRoot: workspace, Harness: "claude"}, child.Process)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(end)
	launcher := exec.CommandContext(t.Context(), binary, "claude", "--workspace", workspace)
	launcher.Env = append(os.Environ(), "AGENTPACK_HOME="+rustHome, "HOME="+t.TempDir())
	launcher.Stderr = os.Stderr
	if err := launcher.Start(); err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = launcher.Process.Kill(); _ = launcher.Wait() })

	type reply struct {
		Status     int
		Body, Type string
	}
	probe := func(record network.WorkerRecord, method, path string, auth, origin bool) reply {
		t.Helper()
		ctx, cancel := context.WithTimeout(t.Context(), 2*time.Second)
		defer cancel()
		req, err := http.NewRequestWithContext(ctx, method, "http://"+record.Address+path, nil)
		if err != nil {
			t.Fatal(err)
		}
		if auth {
			req.Header.Set("Authorization", "Bearer "+record.Secret)
		}
		if origin {
			req.Header.Set("Origin", "http://"+record.Address)
		}
		res, err := http.DefaultClient.Do(req)
		if err != nil {
			t.Fatal(err)
		}
		defer res.Body.Close()
		body, err := io.ReadAll(res.Body)
		if err != nil {
			t.Fatal(err)
		}
		return reply{res.StatusCode, string(body), res.Header.Get("Content-Type")}
	}
	goWorker := activePresence(t, goHome)
	rustWorker := activePresence(t, rustHome)
	var observations []map[string]any
	for _, tc := range []struct {
		method, path string
		auth, origin bool
		status       int
	}{
		{"GET", "/state", false, false, 401}, {"GET", "/state", true, true, 401},
		{"GET", "/state", true, false, 200}, {"GET", "/attach", true, false, 409},
		{"GET", "/stop", true, false, 405}, {"POST", "/stop", true, false, 200},
	} {
		want, got := probe(goWorker, tc.method, tc.path, tc.auth, tc.origin), probe(rustWorker, tc.method, tc.path, tc.auth, tc.origin)
		if want.Status != tc.status || got != want {
			t.Errorf("%s %s: Go %+v, Rust %+v", tc.method, tc.path, want, got)
		}
		observations = append(observations, map[string]any{"method": tc.method, "path": tc.path, "auth": tc.auth, "origin": tc.origin,
			"status": want.Status, "body": want.Body, "content_type": want.Type})
	}
	if err := launcher.Wait(); err == nil {
		t.Fatal("presence stop left the launch successful")
	}
	end()
	goRow, rustRow := storedPresence(t, goHome, goWorker.ID), storedPresence(t, rustHome, rustWorker.ID)
	if goRow.EndedAt.IsZero() || rustRow.EndedAt.IsZero() {
		t.Fatal("presence still active after process exit")
	}
	for _, row := range []*session.SessionInfo{&goRow, &rustRow} {
		row.ID, row.StartedAt, row.LastUsed, row.EndedAt = "", time.Time{}, time.Time{}, time.Time{}
	}
	if !reflect.DeepEqual(goRow, rustRow) {
		t.Fatalf("Go presence row %+v differs from Rust row %+v", goRow, rustRow)
	}
	if goParityFixtureDir(t) != "" {
		manifest, err := os.ReadFile(filepath.Join(workspace, "agentpack.toml"))
		if err != nil {
			t.Fatal(err)
		}
		body, err := gateway.NodeRequest(t.Context(), goHome, "GET", "/api/sessions/"+goWorker.ID)
		if err != nil {
			t.Fatal(err)
		}
		var details map[string]any
		if err := json.Unmarshal(body, &details); err != nil {
			t.Fatal(err)
		}
		for _, key := range []string{"id", "started_at", "last_used", "ended_at", "folder_id", "last_event_at"} {
			delete(details, key)
		}
		if actor, ok := details["started_by"].(map[string]any); ok && actor["node"] == session.LocalHostname() {
			actor["node"] = "$HOSTNAME"
		}
		reply, err := json.Marshal(details)
		if err != nil {
			t.Fatal(err)
		}
		recordGoParity(t, "worker.json", observations)
		recordGoParity(t, "launch.json", []any{map[string]any{"script": launcherScript, "manifest": string(manifest),
			"row": json.RawMessage(strings.ReplaceAll(string(reply), workspace, "$WORKSPACE"))}})
	}
	if _, err := network.ReadWorkerRecord(rustHome, rustWorker.ID); !errors.Is(err, os.ErrNotExist) {
		t.Fatalf("worker record still exists or unreadable: %v", err)
	}
	if _, err := os.Stat(filepath.Join(workspace, "pack.lock")); !errors.Is(err, os.ErrNotExist) {
		t.Fatalf("empty project launch created pack.lock: %v", err)
	}
	interrupted := exec.CommandContext(t.Context(), binary, "claude", "--workspace", workspace)
	interrupted.Env = launcher.Env
	interrupted.Stderr = os.Stderr
	if err := interrupted.Start(); err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = interrupted.Process.Kill(); _ = interrupted.Wait() })
	worker := activePresence(t, rustHome)
	if err := interrupted.Process.Signal(syscall.SIGTERM); err != nil {
		t.Fatal(err)
	}
	if err := interrupted.Wait(); err == nil {
		t.Fatal("SIGTERM did not end the child launch")
	}
	if storedPresence(t, rustHome, worker.ID).EndedAt.IsZero() {
		t.Fatal("SIGTERM bypassed presence cleanup")
	}
}

func activePresence(t *testing.T, home string) network.WorkerRecord {
	t.Helper()
	deadline := time.Now().Add(4 * time.Second)
	for time.Now().Before(deadline) {
		entries, err := os.ReadDir(filepath.Join(home, "network", "sessions"))
		if err == nil {
			for _, entry := range entries {
				worker, err := network.ReadWorkerRecord(home, entry.Name())
				if err == nil {
					if _, err := gateway.NodeRequest(t.Context(), home, "GET", "/api/sessions/"+worker.ID); err == nil {
						return worker
					}
				}
			}
		}
		time.Sleep(20 * time.Millisecond)
	}
	t.Fatal("launch presence did not register")
	return network.WorkerRecord{}
}

func storedPresence(t *testing.T, home, id string) session.SessionInfo {
	t.Helper()
	store, err := state.OpenReadOnly(home)
	if err != nil {
		t.Fatal(err)
	}
	defer store.Close()
	row, err := session.StoredSession(t.Context(), store, id)
	if err != nil {
		t.Fatal(err)
	}
	return row
}
