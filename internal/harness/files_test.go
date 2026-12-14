package harness

import (
	"os"
	"path/filepath"
	"runtime"
	"testing"
)

func TestFingerprintFilesRechecksGroupedAbsence(t *testing.T) {
	parent := filepath.Join(t.TempDir(), "config")
	paths := []string{
		filepath.Join(parent, "settings.json"), filepath.Join(parent, "hooks"),
		filepath.Join(parent, "rules"), filepath.Join(parent, "skills"),
	}
	baseline, err := fingerprintFiles(paths, os.Lstat, false)
	if err != nil {
		t.Fatal(err)
	}
	queries := 0
	countStat := func(path string) (os.FileInfo, error) {
		queries++
		return os.Lstat(path)
	}
	if got, err := fingerprintFiles(paths, countStat, true); err != nil || got != baseline || queries != 2 {
		t.Fatalf("grouped absent digest = %q in %d queries, error %v, want %q", got, queries, err, baseline)
	}
	queries = 0
	createOnRecheck := func(path string) (os.FileInfo, error) {
		queries++
		if queries == 2 {
			if err := os.Mkdir(parent, 0o700); err != nil {
				t.Fatal(err)
			}
			if err := os.WriteFile(paths[0], []byte("{}"), 0o600); err != nil {
				t.Fatal(err)
			}
		}
		return os.Lstat(path)
	}
	got, err := fingerprintFiles(paths, createOnRecheck, true)
	if err != nil {
		t.Fatal(err)
	}
	want, err := fingerprintFiles(paths, os.Lstat, false)
	if err != nil || got != want || got == baseline {
		t.Fatalf("digest after concurrent creation = %q, want %q, old %q, error %v", got, want, baseline, err)
	}
}

func TestCopySelectedEntriesMakesReadOnlyConfigWritable(t *testing.T) {
	if runtime.GOOS == "windows" {
		t.Skip("Unix permission bits")
	}
	source, destination := t.TempDir(), t.TempDir()
	config := filepath.Join(source, "config.toml")
	if err := os.WriteFile(config, []byte("original"), 0o400); err != nil {
		t.Fatal(err)
	}
	if err := CopySelectedEntries(source, destination, []string{"config.toml"}); err != nil {
		t.Fatal(err)
	}
	copy := filepath.Join(destination, "config.toml")
	info, err := os.Stat(copy)
	if err != nil || info.Mode().Perm() != 0o600 {
		t.Fatalf("staged config: %v, %v", info, err)
	}
	if err := os.WriteFile(copy, []byte("updated"), 0o600); err != nil {
		t.Fatal(err)
	}
	data, err := os.ReadFile(config)
	if err != nil || string(data) != "original" {
		t.Fatalf("source changed: %q, %v", data, err)
	}
}
