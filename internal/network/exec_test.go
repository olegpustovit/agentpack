package network

import (
	"runtime"
	"strings"
	"testing"
)

func TestRunCommandCapsOutputAtOneMiB(t *testing.T) {
	if runtime.GOOS != "linux" && runtime.GOOS != "darwin" {
		t.Skip("this fixture uses Unix shell commands")
	}
	result, err := RunCommand(t.Context(), t.TempDir(), nil, ExecRequest{Cmd: `
head -c 3000000 /dev/zero | tr '\0' x
printf 'tail out\n'
(head -c 3000000 /dev/zero | tr '\0' y; printf 'tail err\n') >&2
exit 3
`})
	if err != nil || result.ExitCode != 3 || !result.Truncated || len(result.Output) != ShellOutputLimit ||
		len(result.Stdout) != ShellOutputLimit || !strings.HasSuffix(result.Stdout, "xxxtail out\n") ||
		len(result.Stderr) != ShellOutputLimit || !strings.HasSuffix(result.Stderr, "yyytail err\n") {
		t.Fatalf("exit=%d truncated=%v stdout=%d stderr=%d output=%d err=%v",
			result.ExitCode, result.Truncated, len(result.Stdout), len(result.Stderr), len(result.Output), err)
	}
}
