//go:build linux || darwin

package network

import (
	"bufio"
	"context"
	"net"
	"net/http"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/manifest"
	"github.com/olegpustovit/agentpack/internal/state"
)

func appWorkerFixture(t *testing.T, spec manifest.AppSpec) (*state.Store, string, AppLaunch) {
	t.Helper()
	home := t.TempDir()
	db, err := state.Open(home)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = db.Close() })
	node, err := db.NodeID(t.Context())
	if err != nil {
		t.Fatal(err)
	}
	launch := AppLaunch{RunID: NewSessionID(), Checkout: t.TempDir(), Spec: spec}
	if _, err := launch.CheckFolders(); err != nil {
		t.Fatal(err)
	}
	row := state.AppInstance{NodeID: node, Directory: launch.Checkout, ProjectKey: "project", RunID: launch.RunID, Name: "sample", State: "preparing", URLPath: "/", AccountID: "owner", StartedAt: time.Now().UnixMilli()}
	if claimed, err := db.ClaimApp(t.Context(), row, "request", false); err != nil || !claimed {
		t.Fatalf("claim=%v err=%v", claimed, err)
	}
	row.RunID = NewSessionID()
	if claimed, err := db.ClaimApp(t.Context(), row, "second", false); err != nil || claimed {
		t.Fatalf("duplicate claim=%v err=%v", claimed, err)
	}
	return db, home, launch
}

func TestAppWorkerStopsDuringPrepare(t *testing.T) {
	db, home, launch := appWorkerFixture(t, manifest.AppSpec{Prepare: []string{"printf 'preparing-child\n'; exec sleep 60"}, Run: "touch ran"})
	// A hang guard below the prepare sleep, so only /stop can end the prepare in time.
	ctx, cancel := context.WithTimeout(t.Context(), 30*time.Second)
	defer cancel()
	ready, done := make(chan string, 1), make(chan error, 1)
	go func() {
		_, err := runAppWorker(ctx, home, "test", launch, func(id string) error { ready <- id; return nil })
		done <- err
	}()
	select {
	case <-ready:
	case err := <-done:
		t.Fatalf("worker exited early: %v", err)
	case <-ctx.Done():
		t.Fatal(ctx.Err())
	}
	record, err := ReadAppWorker(home, launch.RunID)
	if err != nil {
		t.Fatal(err)
	}
	stream, err := LocalRequest(ctx, record, http.MethodGet, "/logs?follow=1", "", 0)
	if err != nil {
		t.Fatal(err)
	}
	defer stream.Body.Close()
	scanner := bufio.NewScanner(stream.Body)
	var preparing bool
	for scanner.Scan() {
		if strings.Contains(scanner.Text(), "preparing-child") {
			preparing = true
			break
		}
	}
	if !preparing {
		t.Fatalf("app stream missed child output: %v", scanner.Err())
	}
	response, err := LocalRequest(ctx, record, http.MethodPost, "/stop", "", time.Second)
	if err != nil {
		t.Fatal(err)
	}
	defer response.Body.Close()
	if response.StatusCode != 204 {
		t.Fatalf("stop status=%d", response.StatusCode)
	}
	for scanner.Scan() {
	}
	if err := <-done; err != nil {
		t.Fatal(err)
	}
	a, err := db.LocalAppRun(t.Context(), launch.RunID)
	if err != nil || a.State != "stopped" {
		t.Fatalf("state=%v err=%v", a.State, err)
	}
	if _, err := os.Stat(filepath.Join(launch.Checkout, "ran")); !os.IsNotExist(err) {
		t.Fatalf("run command reached: %v", err)
	}
	tail, err := ReadAppLog(home, launch.RunID, 0)
	if err != nil || !strings.Contains(tail.Text, "preparing-child") {
		t.Fatalf("tail=%+v err=%v", tail, err)
	}
}

func TestAppPortBlockRejectsBusyFixedPort(t *testing.T) {
	holder, err := net.Listen("tcp4", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	defer holder.Close()
	port := holder.Addr().(*net.TCPAddr).Port
	db, _, launch := appWorkerFixture(t, manifest.AppSpec{})
	if _, release, err := appPort(t.Context(), db, launch.RunID, port, false); err == nil {
		release()
		t.Fatal("claimed busy port")
	}
	base, release, err := appPort(t.Context(), db, launch.RunID, port, true)
	if err != nil {
		t.Fatal(err)
	}
	defer release()
	if port >= base && port < base+10 {
		t.Fatalf("worktree block %d overlaps fixed port %d", base, port)
	}
}

func TestAppWorkerReadyAfterRestartWithoutPrepare(t *testing.T) {
	exe, err := os.Executable()
	if err != nil {
		t.Fatal(err)
	}
	db, home, launch := appWorkerFixture(t, manifest.AppSpec{Prepare: []string{"touch prepared"}, Run: "exec '" + strings.ReplaceAll(exe, "'", "'\\''") + "' -test.run=^TestProjectAppFixtureChild$", ReadyPath: "/ready"})
	launch.SkipPrepare = true
	launch.Plain = map[string]string{"APP_TEST_CHILD": "1"}
	// A hang guard: the app is this race-instrumented test binary, slow to start on a busy host.
	ctx, cancel := context.WithTimeout(t.Context(), 30*time.Second)
	defer cancel()
	ready, done := make(chan string, 1), make(chan error, 1)
	go func() {
		_, err := runAppWorker(ctx, home, "test", launch, func(id string) error { ready <- id; return nil })
		done <- err
	}()
	select {
	case <-ready:
	case err := <-done:
		t.Fatalf("worker exited early: %v", err)
	case <-ctx.Done():
		t.Fatal(ctx.Err())
	}
	record, err := ReadAppWorker(home, launch.RunID)
	if err != nil {
		t.Fatal(err)
	}
	stream, err := LocalRequest(ctx, record, http.MethodGet, "/logs?follow=1", "", 0)
	if err != nil {
		t.Fatal(err)
	}
	defer stream.Body.Close()
	scanner := bufio.NewScanner(stream.Body)
	var running bool
	for scanner.Scan() {
		if strings.Contains(scanner.Text(), "Ready on port") {
			running = true
			break
		}
	}
	if !running {
		t.Fatalf("readiness was not published: %v", scanner.Err())
	}
	a, err := db.LocalAppRun(ctx, launch.RunID)
	if err != nil || a.State != "running" || a.Port == 0 {
		t.Fatalf("state=%v port=%d err=%v", a.State, a.Port, err)
	}
	if _, err := os.Stat(filepath.Join(launch.Checkout, "prepared")); !os.IsNotExist(err) {
		t.Fatalf("restart ran prepare: %v", err)
	}
	cancel()
	if err := <-done; err != nil {
		t.Fatal(err)
	}
}

func TestProjectAppFixtureChild(t *testing.T) {
	if os.Getenv("APP_TEST_CHILD") != "1" {
		return
	}
	mux := http.NewServeMux()
	mux.HandleFunc("GET /", func(w http.ResponseWriter, _ *http.Request) { w.WriteHeader(http.StatusNoContent) })
	mux.HandleFunc("GET /ready", func(w http.ResponseWriter, _ *http.Request) { w.WriteHeader(http.StatusNoContent) })
	if err := http.ListenAndServe("127.0.0.1:"+os.Getenv("PORT"), mux); err != nil {
		t.Fatal(err)
	}
}
