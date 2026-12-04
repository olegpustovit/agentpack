package network

import (
	"context"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"golang.org/x/sys/windows"
)

func TestWindowsRunCommandSeparatesStreamsAndPreservesExitCode(t *testing.T) {
	directory := t.TempDir()
	env := append(os.Environ(), "AGENTPACK_TEST_SHELL_VALUE=café")
	result, err := RunCommand(t.Context(), directory, env, ExecRequest{Cmd: `
[Console]::WriteLine("$($env:AGENTPACK_TEST_SHELL_VALUE) in $($PWD.Path)")
[Console]::Error.WriteLine('problem')
exit 3
`})
	if err != nil || result.ExitCode != 3 || result.Truncated ||
		strings.TrimSpace(result.Stderr) != "problem" {
		t.Fatalf("result = %+v, %v", result, err)
	}
	shellDir, ok := strings.CutPrefix(strings.TrimSpace(result.Stdout), "café in ")
	if !ok {
		t.Fatalf("unexpected stdout: %q", result.Stdout)
	}
	want, err := os.Stat(directory)
	if err != nil {
		t.Fatal(err)
	}
	// PowerShell can expand the short path used by Go's temporary directory.
	if got, err := os.Stat(shellDir); err != nil || !os.SameFile(got, want) {
		t.Fatalf("shell directory = %q, want %q (%v)", shellDir, directory, err)
	}
}

func TestWindowsRunCommandCancellationKillsJob(t *testing.T) {
	pidPath := filepath.Join(t.TempDir(), "child.pid")
	ctx, cancel := context.WithCancel(t.Context())
	defer cancel()
	env := append(os.Environ(), "AGENTPACK_TEST_PID_FILE="+pidPath)
	done := make(chan error, 1)
	go func() {
		_, err := RunCommand(ctx, filepath.Dir(pidPath), env, ExecRequest{Cmd: `
$child = Start-Process powershell.exe -ArgumentList '-NoProfile','-NonInteractive','-Command','Start-Sleep 120' -PassThru
[IO.File]::WriteAllText($env:AGENTPACK_TEST_PID_FILE, [string]$child.Id)
Start-Sleep 120
`})
		done <- err
	}()
	timer := time.NewTimer(30 * time.Second)
	defer timer.Stop()
	tick := time.NewTicker(5 * time.Millisecond)
	defer tick.Stop()
	var pid uint32
	for pid == 0 {
		select {
		case err := <-done:
			t.Fatal("shell ended before the child started:", err)
		case <-timer.C:
			t.Fatal("shell did not start its child")
		case <-tick.C:
			if data, err := os.ReadFile(pidPath); err == nil {
				_, _ = fmt.Sscan(string(data), &pid)
			}
		}
	}
	child, err := windows.OpenProcess(windows.SYNCHRONIZE, false, pid)
	if err != nil {
		t.Fatal(err)
	}
	defer windows.CloseHandle(child)
	cancel()
	select {
	case err := <-done:
		if !errors.Is(err, context.Canceled) {
			t.Fatalf("command finished with %v", err)
		}
	case <-time.After(5 * time.Second):
		t.Fatal("shell outlived its request")
	}
	if status, err := windows.WaitForSingleObject(child, 500); err != nil || status != windows.WAIT_OBJECT_0 {
		t.Fatalf("descendant survived cancellation: %d, %v", status, err)
	}
}
