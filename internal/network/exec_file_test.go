package network

import (
	"os"
	"path/filepath"
	"strings"
	"testing"
)

func TestRunFileOpReadsWritesAndEdits(t *testing.T) {
	dir := t.TempDir()
	if _, changes, err := RunFileOp(dir, FileOp{Op: "write", Path: "a/b.txt", Content: "one\ntwo\ntwo\n"}); err != nil || len(changes) != 1 {
		t.Fatalf("write: %v %v", changes, err)
	}
	if text, _, err := RunFileOp(dir, FileOp{Op: "read", Path: "a/b.txt", Offset: 2, Limit: 1}); err != nil || text != "two\n" {
		t.Fatalf("read slice = %q, %v", text, err)
	}
	if _, _, err := RunFileOp(dir, FileOp{Op: "edit", Path: "a/b.txt", Old: "two", New: "2"}); err == nil || !strings.Contains(err.Error(), "occurs 2 times") {
		t.Fatalf("ambiguous edit: %v", err)
	}
	if _, _, err := RunFileOp(dir, FileOp{Op: "edit", Path: "a/b.txt", Old: "missing", New: "x"}); err == nil {
		t.Fatal("edit of missing text succeeded")
	}
	if _, changes, err := RunFileOp(dir, FileOp{Op: "edit", Path: "a/b.txt", Old: "two", New: "2", ReplaceAll: true}); err != nil || changes[0].New != "one\n2\n2\n" {
		t.Fatalf("replace all: %v %v", changes, err)
	}
	if _, _, err := RunFileOp(dir, FileOp{Op: "chmod", Path: "a/b.txt"}); err == nil {
		t.Fatal("unknown operation succeeded")
	}
}

func TestApplyPatchAddsUpdatesMovesAndDeletes(t *testing.T) {
	dir := t.TempDir()
	write := func(name, content string) {
		if err := os.WriteFile(filepath.Join(dir, name), []byte(content), 0o755); err != nil {
			t.Fatal(err)
		}
	}
	write("main.go", "package main\n\nfunc main() {\n\tprintln(1)\n}\n\nfunc other() {\n\tprintln(1)\n}\n")
	write("old.txt", "gone\n")
	patch := `*** Begin Patch
*** Add File: new/added.txt
+hello
*** Delete File: old.txt
*** Update File: main.go
*** Move to: cmd/main.go
@@ func other() {
-	println(1)
+	println(2)
*** End Patch`
	summary, changes, err := RunFileOp(dir, FileOp{Op: "patch", Patch: patch})
	if err != nil {
		t.Fatal(err)
	}
	if summary != "A new/added.txt\nD old.txt\nM cmd/main.go" || len(changes) != 4 {
		t.Fatalf("summary %q, %d changes", summary, len(changes))
	}
	moved, err := os.ReadFile(filepath.Join(dir, "cmd/main.go"))
	if err != nil || string(moved) != "package main\n\nfunc main() {\n\tprintln(1)\n}\n\nfunc other() {\n\tprintln(2)\n}\n" {
		t.Fatalf("moved file %q: %v", moved, err)
	}
	for _, gone := range []string{"main.go", "old.txt"} {
		if _, err := os.Stat(filepath.Join(dir, gone)); !os.IsNotExist(err) {
			t.Fatalf("%s still exists", gone)
		}
	}
	if added, _ := os.ReadFile(filepath.Join(dir, "new/added.txt")); string(added) != "hello\n" {
		t.Fatalf("added = %q", added)
	}

	// A hunk that does not apply leaves every file as it was.
	write("keep.txt", "a\n")
	_, _, err = RunFileOp(dir, FileOp{Op: "patch", Patch: "*** Begin Patch\n*** Add File: x.txt\n+x\n*** Update File: keep.txt\n@@\n-zzz\n+y\n*** End Patch"})
	if err == nil || !strings.Contains(err.Error(), "not found") {
		t.Fatalf("bad hunk: %v", err)
	}
	if _, err := os.Stat(filepath.Join(dir, "x.txt")); !os.IsNotExist(err) {
		t.Fatal("a failed patch wrote a file")
	}
}
