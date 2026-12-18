package integration

import (
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"sync"
	"testing"
)

var buildGoCLI = sync.OnceValues(func() (string, error) {
	root := os.Getenv("AGENTPACK_TEST_CLI_BUILD_ROOT")
	if root == "" {
		return "", fmt.Errorf("integration CLI build directory is unavailable")
	}
	binary := filepath.Join(root, "agentpack")
	if runtime.GOOS == "windows" {
		binary += ".exe"
	}
	cmd := exec.Command("go", "build", "-o", binary, "./cmd/agentpack")
	cmd.Dir = ".."
	if output, err := cmd.CombinedOutput(); err != nil {
		return "", fmt.Errorf("build Go CLI: %w\n%s", err, output)
	}
	return binary, nil
})

// CompiledGoCLI shares the reference binary between integration fixtures.
func CompiledGoCLI(t *testing.T) string {
	t.Helper()
	binary, err := buildGoCLI()
	if err != nil {
		t.Fatal(err)
	}
	return binary
}
