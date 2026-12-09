//go:build linux || darwin

package network

import (
	"encoding/json"
	"os"
	"os/exec"
	"path/filepath"
	"syscall"
	"testing"
	"time"
)

func TestRecoverAppProcessKillsOnlyItsOwnGroup(t *testing.T) {
	child := exec.Command("sleep", "30")
	child.SysProcAttr = &syscall.SysProcAttr{Setpgid: true}
	if err := child.Start(); err != nil {
		t.Fatal(err)
	}
	exited := make(chan error, 1)
	go func() { exited <- child.Wait() }()
	t.Cleanup(func() { _ = syscall.Kill(-child.Process.Pid, syscall.SIGKILL) })
	file := filepath.Join(t.TempDir(), "child.json")
	record := func(birth string) {
		data, _ := json.Marshal(appProcess{PID: child.Process.Pid, Birth: birth})
		if err := os.WriteFile(file, data, 0600); err != nil {
			t.Fatal(err)
		}
	}
	// A stale record (the PID now names someone else's process) is not ours to kill.
	record("1")
	if err := RecoverAppProcess(file); err != nil {
		t.Fatalf("stale record: %v", err)
	}
	select {
	case <-exited:
		t.Fatal("recovery killed a process it did not start")
	case <-time.After(50 * time.Millisecond):
	}
	record(appProcessBirth(child.Process.Pid))
	if err := RecoverAppProcess(file); err != nil {
		t.Fatal(err)
	}
	select {
	case <-exited:
	case <-time.After(5 * time.Second):
		t.Fatal("recovery left its own group running")
	}
}
