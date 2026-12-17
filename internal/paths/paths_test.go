package paths

import (
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"testing"
	"time"
)

func TestFindProjectRootWalksAncestors(t *testing.T) {
	t.Parallel()
	root := t.TempDir()
	if err := os.WriteFile(filepath.Join(root, ManifestName), []byte("name = \"test\"\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	nested := filepath.Join(root, "deep", "nested")
	if err := os.MkdirAll(nested, 0o755); err != nil {
		t.Fatal(err)
	}
	got, err := FindProjectRoot(nested)
	if err != nil {
		t.Fatal(err)
	}
	want, _ := filepath.EvalSymlinks(root)
	if got != want {
		t.Fatalf("FindProjectRoot() = %q, want %q", got, want)
	}
}

func TestStagingRootsAreModeSpecific(t *testing.T) {
	root := t.TempDir()
	setTestStagingRoot(t, filepath.Join(root, "stage"))
	defaultRoot, err := StagingRootForMode(root, "default")
	if err != nil {
		t.Fatal(err)
	}
	designRoot, err := StagingRootForMode(root, "design")
	if err != nil {
		t.Fatal(err)
	}
	if defaultRoot == designRoot || !strings.Contains(designRoot, "design") {
		t.Fatalf("mode roots not distinct: default=%q design=%q", defaultRoot, designRoot)
	}
}

func TestResolveProjectRootOrCWDAcceptsExplicitEmptyProject(t *testing.T) {
	t.Parallel()
	root := t.TempDir()
	got, err := ResolveProjectRootOrCWD(root)
	if err != nil {
		t.Fatal(err)
	}
	want, _ := filepath.EvalSymlinks(root)
	if got != want {
		t.Fatalf("ResolveProjectRootOrCWD() = %q, want %q", got, want)
	}
}

func TestModePathComponentIsStable(t *testing.T) {
	t.Parallel()
	if got, want := ModePathComponent("default"), "default"; got != want {
		t.Fatalf("ModePathComponent(default) = %q, want %q", got, want)
	}
	if got, want := ModePathComponent("Design/UI"), "design-ui-ce3f9bab"; got != want {
		t.Fatalf("ModePathComponent() = %q, want %q", got, want)
	}
}

func TestSharedStagingOverrideSeparatesProjects(t *testing.T) {
	setTestStagingRoot(t, t.TempDir())
	first, second := t.TempDir(), t.TempDir()
	a, err := StagingRootForMode(first, "default")
	if err != nil {
		t.Fatal(err)
	}
	b, err := StagingRootForMode(second, "default")
	if err != nil {
		t.Fatal(err)
	}
	if a == b {
		t.Fatal("override shares staging between projects")
	}
}

func TestWriteAtomicReplacesFileAndLeavesNoTemporary(t *testing.T) {
	t.Parallel()
	directory := t.TempDir()
	name := ManifestName
	if runtime.GOOS != "windows" {
		name = strings.Repeat("x", 250)
	}
	path := filepath.Join(directory, name)
	if err := os.WriteFile(path, []byte("old"), 0o600); err != nil {
		t.Fatal(err)
	}
	if err := WriteAtomic(path, []byte("new"), 0o644, SyncFileAndParent); err != nil {
		t.Fatal(err)
	}
	data, err := os.ReadFile(path)
	entries, _ := os.ReadDir(directory)
	if err != nil || string(data) != "new" || len(entries) != 1 {
		t.Fatalf("data=%q err=%v entries=%v", data, err, entries)
	}
	if info, err := os.Stat(path); err != nil || runtime.GOOS != "windows" && info.Mode().Perm() != 0o644 {
		t.Fatalf("file mode: %v, %v", info, err)
	}
	if err := WriteAtomic(filepath.Join(directory, "missing", "file"), nil, 0o644); err == nil {
		t.Fatal("wrote into a missing directory")
	}
}

// A same-size rewrite with its modification time put back still changes the
// metadata on Unix, through the inode and status-change time.
func TestTreeMetadataSeesARewriteThatRestoresSizeAndTime(t *testing.T) {
	if runtime.GOOS == "windows" {
		t.Skip("no inode or status-change time")
	}
	root := t.TempDir()
	file := filepath.Join(root, "SKILL.md")
	if err := os.WriteFile(file, []byte("first"), 0o644); err != nil {
		t.Fatal(err)
	}
	stamp := time.Now().Add(-time.Hour)
	if err := os.Chtimes(file, stamp, stamp); err != nil {
		t.Fatal(err)
	}
	before, _, err := TreeMetadata(root)
	if err != nil {
		t.Fatal(err)
	}
	// A rename swaps the inode, as an editor's atomic save does.
	if err := os.WriteFile(file+".new", []byte("other"), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := os.Rename(file+".new", file); err != nil {
		t.Fatal(err)
	}
	if err := os.Chtimes(file, stamp, stamp); err != nil {
		t.Fatal(err)
	}
	if after, _, err := TreeMetadata(root); err != nil || after == before {
		t.Fatalf("rewrite with restored size and time went unseen: %v", err)
	}
}

// Real gateways keep their sign-in sharing: the default home and any home outside the temporary
// directory own the user's agent sign-ins. A test or fixture home in it owns only a temporary user home.
func TestOwnsAgentCredentialsRefusesOnlyTemporaryHomes(t *testing.T) {
	root := t.TempDir()
	temp, user := filepath.Join(root, "tmp"), filepath.Join(root, "user")
	for _, key := range []string{"TMPDIR", "TMP", "TEMP"} {
		t.Setenv(key, temp)
	}
	for _, key := range []string{"HOME", "USERPROFILE"} {
		t.Setenv(key, user)
	}
	t.Setenv("XDG_DATA_HOME", "")
	t.Setenv("LOCALAPPDATA", "")
	t.Setenv("AGENTPACK_HOME", "")
	def, err := UserAgentpackHome()
	if err != nil {
		t.Fatal(err)
	}
	fixture := filepath.Join(temp, "agentpack-fixture")
	for home, want := range map[string]bool{def: true, filepath.Join(root, "srv-agentpack"): true, fixture: false} {
		if got := OwnsAgentCredentials(home); got != want {
			t.Errorf("OwnsAgentCredentials(%q) = %t, want %t", home, got, want)
		}
	}
	// A fixture whose user home is a decoy in the temporary directory owns that decoy.
	for _, key := range []string{"HOME", "USERPROFILE"} {
		t.Setenv(key, filepath.Join(temp, "decoy"))
	}
	if !OwnsAgentCredentials(fixture) {
		t.Error("a fixture with a temporary user home was refused")
	}
}
