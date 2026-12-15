//go:build !windows

package integration

import (
	"os"
	"testing"
)

func redirectBootstrapHome(t *testing.T, path, target string) string {
	t.Helper()
	if err := os.Symlink(target, path); err != nil {
		t.Fatal(err)
	}
	return "private directory"
}

func checkPrivateBootstrapPath(t *testing.T, path string, directory bool) {
	t.Helper()
	info, err := os.Lstat(path)
	if err != nil {
		t.Fatal(err)
	}
	var mode os.FileMode = 0600
	if directory {
		mode |= os.ModeDir | 0100
	}
	if info.Mode() != mode {
		t.Fatalf("%s has mode %v, want %v", path, info.Mode(), mode)
	}
}
