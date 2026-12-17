//go:build linux || darwin

package network

import (
	"bufio"
	"context"
	"net"
	"net/http"
	"os"
	"os/signal"
	"path/filepath"
	"strings"
	"syscall"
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
	shortAppStopGrace(t, 600*time.Millisecond)
	exe, err := os.Executable()
	if err != nil {
		t.Fatal(err)
	}
	script := "APP_TEST_CHILD=cleanup '" + strings.ReplaceAll(exe, "'", "'\\''") + "' -test.run=^TestProjectAppFixtureChild$ & wait"
	db, home, launch := appWorkerFixture(t, manifest.AppSpec{Prepare: []string{script}, Run: "touch ran"})
	// The prepare child waits for /stop to signal the group.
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
	response, err := LocalRequest(ctx, record, http.MethodPost, "/stop", "", 3*time.Second)
	if err != nil {
		t.Fatal(err)
	}
	defer response.Body.Close()
	if response.StatusCode != 204 {
		tail, _ := ReadAppLog(home, launch.RunID, 0)
		t.Fatalf("stop status=%d tail=%q", response.StatusCode, tail.Text)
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
	if _, err := os.Stat(filepath.Join(launch.Checkout, "cleaned")); err != nil {
		t.Fatalf("stop skipped descendant SIGTERM cleanup: %v (tail %q)", err, tail.Text)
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
	shortAppStopGrace(t, 600*time.Millisecond)
	exe, err := os.Executable()
	if err != nil {
		t.Fatal(err)
	}
	script := "'" + strings.ReplaceAll(exe, "'", "'\\''") + "' -test.run=^TestProjectAppFixtureChild$ & wait"
	db, home, launch := appWorkerFixture(t, manifest.AppSpec{Prepare: []string{"echo prepared >> prepared"}, Run: script, ReadyPath: "/ready"})
	launch.Plain = map[string]string{"APP_TEST_CHILD": "serve"}
	var port int
	for _, restart := range []bool{false, true} {
		if restart {
			old, err := db.LocalAppRun(t.Context(), launch.RunID)
			if err != nil || old.State != "stopped" {
				t.Fatalf("old run state=%s, err=%v", old.State, err)
			}
			launch.RunID, launch.SkipPrepare, launch.Spec.Port = NewSessionID(), true, uint16(port)
			old.RunID, old.State, old.Port = launch.RunID, "starting", 0
			if ok, err := db.ClaimApp(t.Context(), old, "restart", true); err != nil || !ok {
				t.Fatalf("restart claim=%v err=%v", ok, err)
			}
		}
		// Race-instrumented worker startup can be slow on a busy host.
		ctx, cancel := context.WithTimeout(t.Context(), 30*time.Second)
		defer cancel()
		ready, done := make(chan string, 1), make(chan error, 1)
		go func(launch AppLaunch) {
			_, err := runAppWorker(ctx, home, "test", launch, func(id string) error { ready <- id; return nil })
			done <- err
		}(launch)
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
		scanner := bufio.NewScanner(stream.Body)
		var running bool
		for scanner.Scan() {
			if strings.Contains(scanner.Text(), "Ready on port") {
				running = true
				break
			}
		}
		stream.Body.Close()
		if !running {
			tail, _ := ReadAppLog(home, launch.RunID, 0)
			t.Fatalf("readiness was not published: %v (tail %q)", scanner.Err(), tail.Text)
		}
		a, err := db.LocalAppRun(ctx, launch.RunID)
		if err != nil || a.State != "running" || a.Port == 0 || restart && a.Port != port {
			t.Fatalf("state=%v port=%d, previous port=%d, err=%v", a.State, a.Port, port, err)
		}
		port = a.Port
		stop, err := LocalRequest(ctx, record, http.MethodPost, "/stop", "", 3*time.Second)
		if err != nil {
			t.Fatal(err)
		}
		stop.Body.Close()
		if stop.StatusCode != http.StatusNoContent {
			t.Fatalf("stop status=%d", stop.StatusCode)
		}
		if _, err := os.Stat(filepath.Join(launch.Checkout, "cleaned")); err != nil {
			t.Fatalf("stop acknowledged before the old run finished cleanup: %v", err)
		}
		if err := os.Remove(filepath.Join(launch.Checkout, "cleaned")); err != nil {
			t.Fatal(err)
		}
		if err := <-done; err != nil {
			t.Fatal(err)
		}
		cancel()
	}
	if data, err := os.ReadFile(filepath.Join(launch.Checkout, "prepared")); err != nil || string(data) != "prepared\n" {
		t.Fatalf("prepare should run once: %q, err=%v", data, err)
	}
}

func TestProjectAppFixtureChild(t *testing.T) {
	mode := os.Getenv("APP_TEST_CHILD")
	if mode == "" {
		return
	}
	term := make(chan os.Signal, 1)
	signal.Notify(term, syscall.SIGTERM)
	if mode == "cleanup" {
		_, _ = os.Stdout.WriteString("preparing-child\n")
	} else {
		listener, err := net.Listen("tcp4", "127.0.0.1:"+os.Getenv("PORT"))
		if err != nil {
			t.Fatal(err)
		}
		go func() {
			_ = http.Serve(listener, http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
				w.WriteHeader(http.StatusNoContent)
			}))
		}()
	}
	<-term
	time.Sleep(150 * time.Millisecond)
	if err := os.WriteFile("cleaned", nil, 0600); err != nil {
		t.Fatal(err)
	}
	os.Exit(0)
}
