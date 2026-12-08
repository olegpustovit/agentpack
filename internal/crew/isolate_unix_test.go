//go:build darwin || (linux && (amd64 || arm64))

package crew

import (
	"errors"
	"io"
	"os"
	"os/exec"
	"testing"
	"time"
)

func TestCrewProcessGroupRelease(t *testing.T) {
	for _, leaderExited := range []bool{false, true} {
		name, script := "running adapter", "sleep 60 & echo ready; wait"
		if leaderExited {
			name, script = "already killed adapter", "sleep 60 & echo ready; kill -KILL $$"
		}
		t.Run(name, func(t *testing.T) {
			r, w, err := os.Pipe()
			if err != nil {
				t.Fatal(err)
			}
			defer r.Close()
			defer w.Close()
			if err := r.SetReadDeadline(time.Now().Add(5 * time.Second)); err != nil {
				t.Fatal(err)
			}
			cmd := exec.Command("/bin/sh", "-c", script)
			cmd.Stdout = w
			release := isolateProcessGroup(cmd)
			if err := cmd.Start(); err != nil {
				t.Fatal(err)
			}
			defer func() { _ = release() }()
			_ = w.Close()
			ready := make([]byte, len("ready\n"))
			if _, err := io.ReadFull(r, ready); err != nil || string(ready) != "ready\n" {
				t.Fatalf("adapter did not spawn child: %q, %v", ready, err)
			}
			if leaderExited {
				_ = cmd.Wait()
			}
			if err := release(); err != nil {
				t.Fatal(err)
			}
			if !leaderExited {
				_ = cmd.Wait()
			}
			if _, err := r.Read(ready); !errors.Is(err, io.EOF) {
				t.Fatalf("child retained stdout after release: %v", err)
			}
		})
	}
}
