package native

import (
	"os"
	"os/exec"
	"path/filepath"
	"testing"
)

func TestDarwinMeshSecretKeyRejectsExtendedACL(t *testing.T) {
	home := t.TempDir()
	dir := filepath.Join(home, "vault-keys")
	if err := os.Mkdir(dir, 0700); err != nil {
		t.Fatal(err)
	}
	path := filepath.Join(dir, meshKeyFilename)
	key := [32]byte{17}
	if err := os.WriteFile(path, key[:], 0600); err != nil {
		t.Fatal(err)
	}
	if got, err := LoadMeshSecretKey(home); err != nil || got == nil || *got != key {
		t.Fatalf("read private fake key: %v", err)
	}
	if output, err := exec.Command("/bin/chmod", "+a", "everyone allow read", path).CombinedOutput(); err != nil {
		t.Fatalf("set fixture ACL: %v: %s", err, output)
	}
	if got, err := LoadMeshSecretKey(home); err == nil || got != nil {
		t.Fatal("accepted an extended ACL granting access to everyone")
	}
}
