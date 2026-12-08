package network

import (
	"bufio"
	"bytes"
	"errors"
	"strings"
	"testing"
)

func TestWorkerStartupPipePreservesMultilineForkFailure(t *testing.T) {
	reason := "acp session/fork: failed to prepare paginated fork:\ndurable rollout shrank before projection: /home/user/.codex/sessions/rollout.jsonl"
	var output bytes.Buffer
	WriteWorkerStartupError(&output, errors.New(reason))
	scanner := bufio.NewScanner(&output)
	if !scanner.Scan() {
		t.Fatal("worker sent no startup error")
	}
	if err := workerStartupError(scanner.Text()); err == nil || err.Error() != reason {
		t.Fatalf("startup error=%v", err)
	}
	if scanner.Scan() || workerStartupError("session-91a5033d92220efdaa09c3d6c7a9791b") != nil {
		t.Fatal("startup error changed readiness framing")
	}
	WriteWorkerStartupError(&output, errors.New("bearer authorization: Bearer abcsecret-4257-token"))
	if strings.Contains(output.String(), "abcsecret-4257-token") {
		t.Fatal("worker startup error leaked a credential")
	}
}
