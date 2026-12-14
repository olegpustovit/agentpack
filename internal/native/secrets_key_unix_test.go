//go:build linux || darwin

package native

import (
	"os"
	"path/filepath"
	"testing"

	"golang.org/x/sys/unix"
)

func TestLoadMeshSecretKey(t *testing.T) {
	home := t.TempDir()
	dir := filepath.Join(home, "vault-keys")
	path := filepath.Join(dir, meshKeyFilename)
	rejected := func() {
		t.Helper()
		if got, err := LoadMeshSecretKey(home); err == nil || got != nil {
			t.Fatal("accepted an insecure or invalid key fixture")
		}
	}
	rejected()
	if _, err := os.Lstat(dir); !os.IsNotExist(err) {
		t.Fatal("loading a missing key created a directory")
	}
	if err := os.Mkdir(dir, 0700); err != nil {
		t.Fatal(err)
	}
	key := [32]byte{7}
	for _, data := range [][]byte{key[:31], append(key[:], '\n'), make([]byte, 32)} {
		if err := os.WriteFile(path, data, 0600); err != nil {
			t.Fatal(err)
		}
		rejected()
	}
	if err := os.WriteFile(path, key[:], 0600); err != nil {
		t.Fatal(err)
	}
	if got, err := LoadMeshSecretKey(home); err != nil || got == nil || *got != key {
		t.Fatalf("read private fake key: %v", err)
	}
	if err := os.Chmod(path, 0640); err != nil {
		t.Fatal(err)
	}
	rejected()
	if err := os.Chmod(path, 0600); err != nil {
		t.Fatal(err)
	}
	if err := os.Chmod(dir, 0750); err != nil {
		t.Fatal(err)
	}
	rejected()
	if err := os.Chmod(dir, 0700); err != nil {
		t.Fatal(err)
	}
	target := filepath.Join(home, "other.key")
	if err := os.Rename(path, target); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink(target, path); err != nil {
		t.Fatal(err)
	}
	rejected()
	if err := os.Remove(path); err != nil {
		t.Fatal(err)
	}
	if err := unix.Mkfifo(path, 0600); err != nil {
		t.Fatal(err)
	}
	rejected()
	if err := os.Remove(path); err != nil {
		t.Fatal(err)
	}
	if err := os.Rename(target, path); err != nil {
		t.Fatal(err)
	}
	moved := filepath.Join(home, "other-dir")
	if err := os.Rename(dir, moved); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink(moved, dir); err != nil {
		t.Fatal(err)
	}
	rejected()
}
