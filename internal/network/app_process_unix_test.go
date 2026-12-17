//go:build linux || darwin

package network

import (
	"context"
	"encoding/json"
	"errors"
	"os"
	"os/exec"
	"path/filepath"
	"syscall"
	"testing"
	"time"
)

func TestRecoverAppProcessKillsOnlyItsOwnGroup(t *testing.T) {
	shortAppStopGrace(t, 600*time.Millisecond)
	root := t.TempDir()
	child := exec.Command("/bin/sh", "-c", `trap 'touch cleaned; exit' TERM; touch ready; while :; do sleep 0.1; done`)
	child.Dir = root
	child.SysProcAttr = &syscall.SysProcAttr{Setpgid: true}
	if err := child.Start(); err != nil {
		t.Fatal(err)
	}
	exited := make(chan error, 1)
	go func() { exited <- child.Wait() }()
	t.Cleanup(func() { _ = syscall.Kill(-child.Process.Pid, syscall.SIGKILL) })
	waitForAppFile(t, root, "ready")
	file := filepath.Join(root, "child.json")
	record := func(birth string) {
		data, _ := json.Marshal(appProcess{PID: child.Process.Pid, Birth: birth})
		if err := os.WriteFile(file, data, 0600); err != nil {
			t.Fatal(err)
		}
	}
	// A stale record (the PID now names someone else's process) is not ours to kill.
	birth := appProcessBirth(child.Process.Pid)
	record(birth + "0")
	if err := RecoverAppProcess(file); err != nil {
		t.Fatalf("stale record: %v", err)
	}
	select {
	case <-exited:
		t.Fatal("recovery killed a process it did not start")
	case <-time.After(50 * time.Millisecond):
	}
	record(birth)
	if err := RecoverAppProcess(file); err != nil {
		t.Fatal(err)
	}
	select {
	case <-exited:
	case <-time.After(5 * time.Second):
		t.Fatal("recovery left its own group running")
	}
	if _, err := os.Stat(filepath.Join(root, "cleaned")); err != nil {
		t.Fatalf("recovery skipped SIGTERM cleanup: %v", err)
	}
}

func shortAppStopGrace(t *testing.T, grace time.Duration) {
	t.Helper()
	previous := appStopGrace
	appStopGrace = grace
	t.Cleanup(func() { appStopGrace = previous })
}

func TestAppStopEscalatesAfterGrace(t *testing.T) {
	shortAppStopGrace(t, 100*time.Millisecond)
	dir := t.TempDir()
	file := filepath.Join(dir, "child.json")
	ctx, cancel := context.WithCancel(t.Context())
	defer cancel()
	done := make(chan string, 1)
	go func() {
		const script = "trap '' TERM; touch ready; exec sleep 60"
		code, _ := runAppCommand(t.Context(), ctx, file, AppLaunch{Checkout: dir}, script, appHostEnvironment(), nil, &appLog{changed: make(chan struct{})}, nil)
		done <- code
	}()
	waitForAppFile(t, dir, "child.json")
	waitForAppFile(t, dir, "ready")
	data, err := os.ReadFile(file)
	var process appProcess
	if err != nil || json.Unmarshal(data, &process) != nil || process.PID < 2 {
		t.Fatalf("no valid process record: %v", err)
	}
	start := time.Now()
	cancel()
	const margin = 750 * time.Millisecond
	select {
	case code := <-done:
		if code != "stopped" {
			t.Fatalf("exit = %q, want stopped", code)
		}
	case <-time.After(appStopGrace + margin):
		_ = syscall.Kill(-process.PID, syscall.SIGKILL)
		<-done
		t.Fatal("stop exceeded grace and margin")
	}
	if elapsed := time.Since(start); elapsed < appStopGrace || elapsed > appStopGrace+margin {
		t.Fatalf("stop elapsed %v, grace %v", elapsed, appStopGrace)
	}
	if err := syscall.Kill(-process.PID, 0); !errors.Is(err, syscall.ESRCH) {
		t.Fatalf("group remains after stop: %v", err)
	}
}

func waitForAppFile(t *testing.T, dir, file string) {
	t.Helper()
	deadline := time.Now().Add(time.Second)
	for {
		if _, err := os.Stat(filepath.Join(dir, file)); err == nil {
			return
		} else if !os.IsNotExist(err) || time.Now().After(deadline) {
			t.Fatal(err)
		}
		time.Sleep(5 * time.Millisecond)
	}
}
