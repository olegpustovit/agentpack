package network

import (
	"runtime"
	"strings"
	"testing"

	"github.com/olegpustovit/agentpack/internal/acp"
)

func TestRunCommandCapsOutputAtOneMiB(t *testing.T) {
	if runtime.GOOS != "linux" && runtime.GOOS != "darwin" {
		t.Skip("sh runs through PTY terminals, which are unix-only in this build")
	}
	pool := acp.NewTerminalPool()
	defer pool.Close()
	result, err := RunCommand(t.Context(), pool, t.TempDir(), nil, ExecRequest{Cmd: "head -c 3000000 /dev/zero | tr '\\0' x; echo tail"})
	if err != nil || result.ExitCode != 0 || !result.Truncated || len(result.Output) > shellOutputLimit || len(result.Output) < shellOutputLimit-10 || !strings.HasSuffix(result.Output, "xxxtail\n") {
		t.Fatalf("exit=%d truncated=%v len=%d err=%v", result.ExitCode, result.Truncated, len(result.Output), err)
	}
}
