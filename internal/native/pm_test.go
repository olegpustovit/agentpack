//go:build (linux || darwin || windows) && (amd64 || arm64)

package native

import (
	"context"
	"crypto/sha256"
	"encoding/json"
	"fmt"
	"net/http"
	"net/http/httptest"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"slices"
	"strings"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/paths"
)

func TestPMCargoLibrary(t *testing.T) {
	cargo, err := exec.LookPath("cargo")
	if err != nil {
		t.Skip("cargo is unavailable")
	}
	versionCmd := exec.Command(cargo, "--version")
	versionCmd.Dir = "../../rustlibs"
	version, err := versionCmd.Output()
	var major, minor int
	if n, _ := fmt.Sscanf(string(version), "cargo %d.%d", &major, &minor); err != nil || n != 2 || major < 1 || major == 1 && minor < 99 {
		t.Skipf("Rust workspace requires Cargo 1.99 or newer (got %q, %v)", version, err)
	}
	target := t.TempDir()
	build := exec.Command(cargo, "build", "-p", "ap_pm", "-p", "ap_harness_agy", "--locked", "--offline", "--target-dir", target)
	build.Dir = versionCmd.Dir
	if output, err := build.CombinedOutput(); err != nil {
		t.Fatalf("build libap_pm: %v\n%s", err, output)
	}
	name := releaseLibraryFilename("pm")
	if runtime.GOOS == "windows" {
		name = strings.TrimPrefix(name, "lib") // Cargo emits ap_pm.dll.
	}
	path := filepath.Join(target, "debug", name)
	t.Run("release upgrade", func(t *testing.T) { testPMUpgrade(t, path) })
	t.Run("independent release upgrades", func(t *testing.T) {
		agyName := releaseLibraryFilename("harness_agy")
		if runtime.GOOS == "windows" {
			agyName = strings.TrimPrefix(agyName, "lib")
		}
		testIndependentUpgrades(t, path, filepath.Join(target, "debug", agyName))
	})
	t.Run("installed manifest", func(t *testing.T) {
		root := t.TempDir()
		const version = "1.0.0"
		dir := filepath.Join(root, "agentpack-libs", "pm", version)
		if err := os.MkdirAll(dir, 0o755); err != nil {
			t.Fatal(err)
		}
		data, err := os.ReadFile(path)
		if err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(filepath.Join(dir, releaseLibraryFilename("pm")), data, 0o755); err != nil {
			t.Fatal(err)
		}
		for _, tc := range []struct {
			name   string
			digest [sha256.Size]byte
			want   bool
		}{
			{name: "match", digest: sha256.Sum256(data), want: true},
			{name: "mismatch"},
		} {
			t.Run(tc.name, func(t *testing.T) {
				manifest, err := json.Marshal(releaseManifest{ABIMajor: pmABIMajor, Libraries: []releaseLibrary{{
					Name: "pm", Version: version, SHA256: map[string]string{runtime.GOOS + "/" + runtime.GOARCH: fmt.Sprintf("%x", tc.digest)},
				}}})
				if err != nil {
					t.Fatal(err)
				}
				if err := os.WriteFile(filepath.Join(root, "release-manifest.json"), manifest, 0o644); err != nil {
					t.Fatal(err)
				}
				var pm *pmLibrary
				findInstalledLibrary(filepath.Join(root, "agentpack"), "pm", pmABIMajor, func(path string) bool {
					pm, _ = loadPM(path)
					return pm != nil
				}, func(error) {})
				if pm != nil {
					pm.unload()
				}
				if (pm != nil) != tc.want {
					t.Fatalf("installed PM loaded = %t, want %t", pm != nil, tc.want)
				}
			})
		}
	})
	t.Setenv("AGENTPACK_LIB_PM", path)
	pm := findPM()
	if pm == nil {
		_, err := loadPM(path)
		t.Fatalf("find libap_pm via override %s: %v", path, err)
	}
	defer pm.unload()
	if got := pm.info.major; got != 1 {
		t.Fatalf("ABI major = %d, want 1", got)
	}
	caps := (uint64(1<<pmOpStageSeed) - 1) | pmConcurrentHandle
	if runtime.GOOS == "windows" {
		caps &^= 1 << (pmOpMaterializeLinkedMarketplace - 1)
		caps |= pmWindowsExecutableStream | pmWindowsStageFiles
	} else {
		caps &^= 1 << (pmOpMaterializeWindowsLinks - 1)
	}
	if pm.info.minor != pmStageMetadataABI || pm.info.caps != caps {
		t.Fatalf("PM ABI minor = %d, caps = %#x", pm.info.minor, pm.info.caps)
	}

	savedPM := processPM
	t.Cleanup(func() { processPM = savedPM })
	processPM = func() *pmLibrary { return pm }
	t.Setenv("AGENTPACK_IMPL_PM", "")
	t.Run("manifest stubs", func(t *testing.T) {
		plain, cursor, ok := ManifestStubs([]byte(`{"name":"test","displayName":"<demo>"}`))
		if !ok || string(plain) != "{\n  \"description\": \"\\u003cdemo\\u003e\",\n  \"name\": \"test\",\n  \"version\": \"1.0.0\"\n}" ||
			string(cursor) != "{\n  \"description\": \"\\u003cdemo\\u003e\",\n  \"displayName\": \"\\u003cdemo\\u003e\",\n  \"name\": \"test\",\n  \"version\": \"1.0.0\"\n}" {
			t.Fatalf("manifest stubs = %s, %s; native %t", plain, cursor, ok)
		}
		if _, _, ok := ManifestStubs([]byte(`{"unknown":1e999}`)); ok {
			t.Fatal("native normalization accepted a number that Go cannot decode")
		}
	})
	t.Run("project manifest stubs", func(t *testing.T) {
		plain, cursor, ok := ProjectManifestStubs("<demo>", "0.0.1", "")
		if !ok || string(plain) != "{\n  \"description\": \"\",\n  \"name\": \"\\u003cdemo\\u003e\",\n  \"version\": \"0.0.1\"\n}" ||
			string(cursor) != "{\n  \"description\": \"\",\n  \"displayName\": \"\\u003cdemo\\u003e\",\n  \"name\": \"\\u003cdemo\\u003e\",\n  \"version\": \"0.0.1\"\n}" {
			t.Fatalf("project manifest stubs = %s, %s; native %t", plain, cursor, ok)
		}
		if _, _, ok := ProjectManifestStubs("invalid\xff", "0.0.1", ""); ok {
			t.Fatal("native projection should decline a non-UTF-8 name")
		}
	})

	root := t.TempDir()
	const emptyTree = "sha256-tree-v2:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
	if runtime.GOOS == "windows" {
		tree := t.TempDir()
		file := filepath.Join(tree, "run.sh")
		if err := os.WriteFile(file, []byte("fixture"), 0o644); err != nil {
			t.Fatal(err)
		}
		if err := paths.PackageFileMode(file, 0o755); err != nil {
			t.Fatal(err)
		}
		want := pmDigestPrefix + fmt.Sprintf("%x", sha256.Sum256([]byte("x\x00run.sh\x007\x00fixture")))
		if got, err := TreeDigest(tree); err != nil || got != want {
			t.Fatalf("native executable digest = %q, %v; want %q", got, err, want)
		}
		if checked, matched := VerifyPackage(tree, want); !checked || !matched {
			t.Fatalf("native executable verify = %t, %t", checked, matched)
		}
		pm.info.caps &^= pmWindowsExecutableStream
		if got, err := TreeDigest(tree); err == nil || got != "" {
			t.Fatalf("older library digest = %q, %v; want a capability error", got, err)
		}
		pm.info.caps |= pmWindowsExecutableStream
		if err := paths.PackageFileMode(file, 0o644); err != nil {
			t.Fatal(err)
		}
		if checked, matched := VerifyPackage(tree, want); !checked || matched {
			t.Fatalf("native tampered executable verify = %t, %t", checked, matched)
		}
	}

	lock := []byte(`lockfile_version = 3

[[packages]]
module = "github.com/acme/demo/plugins/demo"
kind = "plugin"
url = "https://github.com/acme/demo"
owner = "ACME"
repo = "Demo"
path = "plugins/demo"
commit = " ABCDEF "
cache_key = "eebc115e14241e315fb57e853be1c77e0488b1af9ef00889a3c71a9852761865"
content_hash = "` + emptyTree + `"
`)
	encode := func() ([]byte, error) { return lock, nil }

	if digest, err := TreeDigest(root); err != nil || digest != emptyTree {
		t.Fatalf("empty tree digest = %q, %v; want %q", digest, err, emptyTree)
	}
	if !CheckLock(encode) {
		t.Fatal("libap_pm did not accept the valid lock")
	}
	if checked, matched := VerifyPackage(root, emptyTree); !checked || !matched {
		t.Fatalf("VerifyPackage on empty tree = %v, %v; want match", checked, matched)
	}
	if err := os.WriteFile(filepath.Join(root, "file"), []byte("edited"), 0o644); err != nil {
		t.Fatal(err)
	}
	if checked, matched := VerifyPackage(root, emptyTree); !checked || matched {
		t.Fatalf("VerifyPackage on edited tree = %v, %v; want mismatch", checked, matched)
	}
	if checked, matched := VerifyPackage(filepath.Join(root, "missing"), emptyTree); checked || matched {
		t.Fatalf("VerifyPackage on missing tree = %v, %v; want Go diagnostics", checked, matched)
	}
	t.Run("staging file order", func(t *testing.T) {
		tree := t.TempDir()
		if err := os.Mkdir(filepath.Join(tree, "a"), 0o755); err != nil {
			t.Fatal(err)
		}
		want := []string{"a-file", "a/nested.md", "á.md"}
		for _, name := range want {
			if err := os.WriteFile(filepath.Join(tree, filepath.FromSlash(name)), []byte(name), 0o644); err != nil {
				t.Fatal(err)
			}
		}
		if files, ok := StageFiles(tree); !ok || !slices.Equal(files, want) {
			t.Fatalf("StageFiles = %q, %t; want %q", files, ok, want)
		}
		if runtime.GOOS == "windows" {
			t.Run("junction fallback", func(t *testing.T) {
				link := filepath.Join(tree, "junction")
				out, err := exec.Command("cmd", "/c", "mklink", "/J", link, t.TempDir()).CombinedOutput()
				if err != nil {
					t.Skipf("junction unavailable: %v: %s", err, out)
				}
				t.Cleanup(func() { _ = os.Remove(link) })
				if files, ok := StageFiles(tree); ok {
					t.Fatalf("StageFiles accepted a directory junction: %q", files)
				}
			})
		}
	})

	checkArchiveEntry(t)
	if action, ok := PeerArchiveEntry('2', "tools/run", "../README.md"); ok != (runtime.GOOS != "windows") || ok && action != PeerArchiveSymlink {
		t.Fatalf("peer archive entry = %d, %t", action, ok)
	}
	for _, tc := range []struct {
		name, prefix, target, relative string
		flags                          byte
		action                         ArchiveAction
		ok                             bool
	}{
		{"repo/pkg/tools/run", "pkg", "../README.md", "tools/run", ArchiveIsSymlink | ArchiveIsExecutable, ArchiveSymlink | ArchiveExecutable, true},
		{"repo/pkg/tools/", "pkg", "", "tools", ArchiveIsDirectory, ArchiveDirectory, true},
		{"repo/pkg-other/run", "pkg", "", "", 0, ArchiveSkip, true},
		{"repo/pkg/", "pkg", "", "", ArchiveIsDirectory, ArchiveSkip, true},
		{"repo/README.md", "", "", "README.md", 0, ArchiveFile, true},
		{"repo/pkg/tools/../run", "pkg", "", "", 0, ArchiveSkip, false},
		{"repo/pkg/../../outside", "pkg", "", "", 0, ArchiveSkip, false},
		{"repo/pkg//absolute", "pkg", "", "", 0, ArchiveSkip, false},
		{"./repo/pkg/tools/run", "pkg", "", "", 0, ArchiveSkip, false},
		{`repo\pkg\run`, "pkg", "", "", 0, ArchiveSkip, false},
	} {
		if relative, action, ok := ArchiveHeader(tc.flags, tc.name, tc.prefix, tc.target); relative != tc.relative || action != tc.action || ok != tc.ok {
			t.Errorf("ArchiveHeader(%q, %q) = %q, %d, %t; want %q, %d, %t", tc.name, tc.prefix, relative, action, ok, tc.relative, tc.action, tc.ok)
		}
	}
	if runtime.GOOS == "windows" {
		if _, _, ok := ArchiveHeader(ArchiveIsSymlink, "repo/pkg/link", "pkg", "C:README.md"); ok {
			t.Fatal("ArchiveHeader handled a Windows volume instead of using Go path policy")
		}
	}

	if runtime.GOOS != "windows" {
		if allowed, checked := ArchiveLink("scripts", "../README.md"); !allowed || !checked {
			t.Fatalf("ArchiveLink for a sibling = %t, %t", allowed, checked)
		}
		if allowed, checked := ArchiveLink("", "/README.md"); allowed || !checked {
			t.Fatalf("ArchiveLink for an absolute target = %t, %t", allowed, checked)
		}

		paths := slices.Values([]string{".claude/skills/demo/SKILL.md", "skills/demo/a.md", "ignore.txt"})
		want := []StageFileClass{{Markdown: true}, {SupportPath: "skills/demo/a.md"}, {}}
		if classes, ok := ClassifyStageFiles(paths, ""); !ok || !slices.Equal(classes, want) {
			t.Fatalf("ClassifyStageFiles = %+v, %t; want %+v", classes, ok, want)
		}

		if files, ok := StageFiles(root); !ok || len(files) != 1 || files[0] != "file" {
			t.Fatalf("StageFiles = %q, %t; want [file], true", files, ok)
		}
		if err := os.Symlink("file", filepath.Join(root, "link")); err != nil {
			t.Fatal(err)
		}
		if files, ok := StageFiles(root); ok {
			t.Fatalf("StageFiles accepted a symlink: %q", files)
		}
	}

	if wave, ok := ResolveWave("b\x00a\x00b\x00c\x00"); !ok || strings.Join(wave, ",") != "b,a,c" {
		t.Fatalf("ResolveWave = %q, %t; want [b a c], true", wave, ok)
	}

	if action, ok := ResolveEdge(ResolveWasQueued|ResolveWasResolved, "new", "old"); !ok || action != ResolveRepin {
		t.Fatalf("ResolveEdge = %d, %t; want repin", action, ok)
	}

	t.Run("staging snapshot", checkStageSnapshot)

	if CheckLock(func() ([]byte, error) {
		return []byte(strings.Replace(string(lock), " ABCDEF ", "123456", 1)), nil
	}) {
		t.Fatal("libap_pm accepted a changed commit with the old cache key")
	}

	t.Run("candidate selection", func(t *testing.T) {
		versions := []ResolveVersion{
			{Index: 5, Major: 2, Prerelease: "rc.2"},
			{Index: 8, Major: 2, Prerelease: "rc.10"},
			{Index: 9, Major: 1},
		}
		if index, ok := ResolveCandidate(len(versions), slices.Values(versions)); !ok || index != 8 {
			t.Fatalf("candidate = %d, %t", index, ok)
		}
		if index, ok := ResolveCandidate(0, slices.Values([]ResolveVersion{})); !ok || index != -1 {
			t.Fatalf("empty candidate set = %d, %t", index, ok)
		}
		versions[0].Prerelease = versions[1].Prerelease
		if _, ok := ResolveCandidate(len(versions), slices.Values(versions)); ok {
			t.Fatal("tied maximum should use Go selection")
		}
	})

	t.Run("archive package root", func(t *testing.T) {
		roots := []string{"a/b", "a", ""}
		if index, checked := ArchivePackageRoot(roots, []string{"SKILL.md", "a/.agents/plugins/marketplace.json"}); !checked || index != 1 {
			t.Fatalf("archive package root = %d, %t", index, checked)
		}
		if index, checked := ArchivePackageRoot(roots, []string{"/SKILL.md", "a/b//SKILL.md", "a/b/README.md"}); !checked || index != len(roots) {
			t.Fatalf("archive package root with no marker = %d, %t", index, checked)
		}
	})

	call := pm.call
	t.Run("unsupported", func(t *testing.T) {
		pm.call = func(uintptr, uint32, *apBuf, uintptr, *apBuf, uintptr) int32 { return pmUnsupported }
		defer func() { pm.call = call }()
		checkPMFallback(t, encode, root, emptyTree)
	})
	t.Run("legacy capability mask", func(t *testing.T) {
		info := pm.info
		pm.info.minor, pm.info.caps = 0, 0
		pm.call = func(h uintptr, op uint32, in *apBuf, nin uintptr, out *apBuf, nout uintptr) int32 {
			if op > pmOpVerify {
				t.Fatalf("dispatched unsupported PM op %d", op)
			}
			return call(h, op, in, nin, out, nout)
		}
		defer func() { pm.info, pm.call = info, call }()
		emptyRoot := t.TempDir()
		wantDigest := emptyTree
		if runtime.GOOS == "windows" {
			wantDigest = ""
		}
		if digest, err := TreeDigest(emptyRoot); digest != wantDigest || (err != nil) != (wantDigest == "") {
			t.Fatalf("legacy TreeDigest = %q, %v", digest, err)
		}
		if !CheckLock(encode) {
			t.Fatal("legacy lock check was skipped")
		}
		if checked, matched := VerifyPackage(emptyRoot, emptyTree); checked != (wantDigest != "") || matched != checked {
			t.Fatalf("legacy cache verification = %t, %t", checked, matched)
		}
		checkOptionalPMFallback(t, root)
		if _, checked := ArchivePackageRoot([]string{""}, []string{"SKILL.md"}); checked {
			t.Fatal("archive package root was accepted without a capability bit")
		}
		if _, ok := ResolveCandidate(0, func(func(ResolveVersion) bool) {
			t.Fatal("visited candidates without a capability bit")
		}); ok {
			t.Fatal("candidate selection was accepted without a capability bit")
		}
	})
	t.Run("forced Go", func(t *testing.T) {
		t.Setenv("AGENTPACK_IMPL_PM", "go")
		checkOptionalPMFallback(t, root)
	})
	t.Run("missing library", func(t *testing.T) {
		t.Setenv("AGENTPACK_LIB_PM", filepath.Join(target, "missing"))
		processPM = findPM
		defer func() { processPM = func() *pmLibrary { return pm } }()
		checkPMFallback(t, encode, root, emptyTree)
	})
}

func TestNativeStageSnapshotParity(t *testing.T) {
	if os.Getenv("AGENTPACK_TEST_PM_STAGE_SNAPSHOT") != "native" {
		t.Skip("requires PM release qualification")
	}
	checkStageSnapshot(t)
}

func checkStageSnapshot(t *testing.T) {
	tree := t.TempDir()
	if err := os.Mkdir(filepath.Join(tree, "a"), 0o755); err != nil {
		t.Fatal(err)
	}
	for _, path := range []string{"a-file", "a/nested"} {
		file := filepath.Join(tree, filepath.FromSlash(path))
		if err := os.WriteFile(file, []byte(path), 0o751); err != nil {
			t.Fatal(err)
		}
		if err := paths.PackageFileMode(file, 0o751); err != nil {
			t.Fatal(err)
		}
		mtime := time.Unix(-15, 123456789)
		if err := os.Chtimes(file, mtime, mtime); err != nil {
			t.Fatal(err)
		}
	}
	want, _, err := paths.TreeMetadata(tree)
	if err != nil {
		t.Fatal(err)
	}
	digest, files, ok := StageSnapshot(tree)
	if !ok || digest != want || !slices.Equal(files, []string{"a-file", "a/nested"}) {
		t.Fatalf("snapshot = %q, %q, %t; want digest %q and both paths", digest, files, ok, want)
	}
	if err := os.Symlink(filepath.Join(tree, "a", "nested"), filepath.Join(tree, "link")); err != nil {
		if runtime.GOOS == "windows" {
			t.Logf("Windows symlink fixture unavailable: %v", err)
			return
		}
		t.Fatal(err)
	}
	want, _, err = paths.TreeMetadata(tree)
	if err != nil {
		t.Fatal(err)
	}
	if digest, files, ok := StageSnapshot(tree); !ok || digest != want || files != nil {
		t.Fatalf("linked snapshot = %q, %q, %t; want digest %q and no regular listing", digest, files, ok, want)
	}
}

// TestPMRelease011 uses an unpacked PM 0.1.1 release library supplied by qualification.
func TestPMRelease011(t *testing.T) {
	path := os.Getenv("AGENTPACK_TEST_PM_011")
	if path == "" {
		t.Skip("set AGENTPACK_TEST_PM_011 to the absolute PM 0.1.1 library path")
	}
	pm, err := loadPM(path)
	if err != nil {
		t.Fatal(err)
	}
	defer pm.unload()
	caps := uint64(1<<pmOpResolveCandidate) - 1
	if runtime.GOOS != "linux" {
		caps &^= 1 << (pmOpStageSnapshot - 1)
	}
	if runtime.GOOS == "windows" {
		caps |= pmWindowsExecutableStream
	}
	if pm.info.minor != 8 || pm.info.caps != caps {
		t.Fatalf("PM 0.1.1 ABI minor = %d, caps = %#x", pm.info.minor, pm.info.caps)
	}
	savedPM := processPM
	defer func() { processPM = savedPM }()
	processPM = func() *pmLibrary { return pm }
	t.Setenv("AGENTPACK_IMPL_PM", "")
	checkArchiveEntry(t)
	if _, ok := PeerArchiveEntry('0', "README.md", ""); ok {
		t.Fatal("older PM library unexpectedly handled peer archive headers")
	}
	if index, checked := ResolveCandidate(1, slices.Values([]ResolveVersion{{Index: 0, Major: 2}})); !checked || index != 0 {
		t.Fatalf("PM 0.1.1 candidate selection = %d, %t; want 0, true", index, checked)
	}
	if runtime.GOOS == "windows" {
		if files, ok := StageFiles(t.TempDir()); ok {
			t.Fatalf("PM 0.1.1 advertised Windows staging support: %q", files)
		}
	}
	if _, checked := ArchivePackageRoot([]string{""}, []string{"SKILL.md"}); checked {
		t.Fatal("PM 0.1.1 unexpectedly handled archive package root selection")
	}
	if _, _, ok := ArchiveHeader(0, "repo/README.md", "", ""); ok {
		t.Fatal("PM 0.1.1 unexpectedly handled archive header planning")
	}
	if _, _, ok := ManifestStubs([]byte("{}")); ok {
		t.Fatal("PM 0.1.1 unexpectedly handled manifest normalization")
	}
	if _, _, ok := ProjectManifestStubs("demo", "0.0.1", ""); ok {
		t.Fatal("PM 0.1.1 unexpectedly handled project manifest projection")
	}
	root := t.TempDir()
	const emptyTree = "sha256-tree-v2:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
	if digest, err := TreeDigest(root); err != nil || digest != emptyTree {
		t.Fatalf("PM 0.1.1 digest = %q, %v", digest, err)
	}
	if checked, matched := VerifyPackage(root, emptyTree); !checked || !matched {
		t.Fatalf("PM 0.1.1 verification = %t, %t", checked, matched)
	}
}

func checkArchiveEntry(t *testing.T) {
	t.Helper()
	if action, ok := ArchiveEntry(ArchiveIsSymlink|ArchiveIsExecutable, "scripts", "../README.md"); !ok || action != ArchiveSymlink|ArchiveExecutable {
		t.Fatalf("ArchiveEntry = %d, %t; want executable symlink", action, ok)
	}
	if action, ok := ArchiveEntry(ArchiveBelowLink|ArchiveIsSymlink, "scripts", "../README.md"); !ok || action != ArchiveSkip {
		t.Fatalf("ArchiveEntry below a link = %d, %t; want skip", action, ok)
	}
	if runtime.GOOS == "windows" {
		if _, ok := ArchiveEntry(ArchiveIsExecutable, "scripts", ""); ok {
			t.Fatal("ArchiveEntry handled an ordinary Windows header instead of using Go")
		}
		if _, ok := ArchiveEntry(ArchiveIsSymlink, "scripts", "C:README.md"); ok {
			t.Fatal("ArchiveEntry handled a Windows volume instead of using Go path policy")
		}
	}
}

func checkPMFallback(t *testing.T, encode func() ([]byte, error), root, expected string) {
	t.Helper()
	if got, err := TreeDigest(root); err == nil || got != "" {
		t.Fatalf("TreeDigest = %q, %v; want a native digest error", got, err)
	}
	if CheckLock(encode) {
		t.Fatal("CheckLock accepted the lock without falling back")
	}
	checkOptionalPMFallback(t, root)
	if checked, matched := VerifyPackage(root, expected); checked || matched {
		t.Fatalf("VerifyPackage = %v, %v; want fallback", checked, matched)
	}
}

func checkOptionalPMFallback(t *testing.T, root string) {
	t.Helper()
	if _, _, ok := ProjectManifestStubs("demo", "0.0.1", ""); ok {
		t.Fatal("ProjectManifestStubs succeeded without falling back")
	}
	if _, _, ok := ManifestStubs([]byte("{}")); ok {
		t.Fatal("ManifestStubs succeeded without falling back")
	}
	if _, ok := ResolveWave("a\x00"); ok {
		t.Fatal("ResolveWave succeeded without falling back")
	}
	if _, ok := ClassifyStageFiles(slices.Values([]string{"SKILL.md"}), "demo"); ok {
		t.Fatal("ClassifyStageFiles succeeded without falling back")
	}
	if _, ok := ResolveEdge(ResolveWasResolved, "new", "old"); ok {
		t.Fatal("ResolveEdge succeeded without falling back")
	}
	if _, ok := ArchiveEntry(ArchiveIsSymlink, "scripts", "../README.md"); ok {
		t.Fatal("ArchiveEntry succeeded without falling back")
	}
	if _, _, ok := ArchiveHeader(0, "repo/README.md", "", ""); ok {
		t.Fatal("ArchiveHeader succeeded without falling back")
	}
	if _, checked := ArchiveLink("scripts", "../README.md"); checked {
		t.Fatal("ArchiveLink succeeded without falling back")
	}
	if digest, _, _ := StageSnapshot(root); digest != "" {
		t.Fatal("StageSnapshot succeeded without falling back")
	}
	if _, ok := StageFiles(root); ok {
		t.Fatal("StageFiles succeeded without falling back")
	}
}

func testPMUpgrade(t *testing.T, path string) {
	t.Helper()
	home := t.TempDir()
	t.Setenv("AGENTPACK_HOME", home)
	t.Setenv("AGENTPACK_LIB_PM", "")
	data, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	digest := sha256.Sum256(data)
	target := runtime.GOOS + "/" + runtime.GOARCH
	mux := http.NewServeMux()
	for _, release := range []struct{ version, hash string }{
		{"1.0.0", fmt.Sprintf("%x", digest)},
		{"1.0.1", strings.Repeat("0", 64)},
		{"1.0.2", fmt.Sprintf("%x", digest)},
	} {
		prefix := "/" + release.version + "/"
		pin, err := json.Marshal(releaseManifest{ABIMajor: pmABIMajor, Libraries: []releaseLibrary{{
			Name: "pm", Version: release.version, SHA256: map[string]string{target: release.hash},
		}}})
		if err != nil {
			t.Fatal(err)
		}
		mux.HandleFunc(prefix+"release-manifest.json", func(w http.ResponseWriter, _ *http.Request) { _, _ = w.Write(pin) })
		name := releaseLibraryFilename("pm")
		suffix := filepath.Ext(name)
		asset := strings.TrimSuffix(name, suffix) + "-" + strings.ReplaceAll(target, "/", "_") + suffix
		mux.HandleFunc(prefix+asset, func(w http.ResponseWriter, _ *http.Request) { _, _ = w.Write(data) })
	}
	server := httptest.NewServer(mux)
	defer server.Close()
	ctx := context.Background()
	upgrade := func(version string) error {
		return upgradeLibrary(ctx, server.Client(), server.URL+"/"+version+"/", home, "pm", version)
	}
	for _, version := range []string{"1.0.0", "1.0.0"} {
		if err := upgrade(version); err != nil {
			t.Fatal(err)
		}
	}
	if err := upgrade("1.0.1"); err == nil || !strings.Contains(err.Error(), "SHA-256 mismatch") {
		t.Fatalf("tampered upgrade: %v", err)
	}
	lock, err := readLibraryLock(filepath.Join(home, "libs.lock"))
	if err != nil {
		t.Fatal(err)
	}
	entry, _, err := libraryRelease(lock.releaseManifest, "pm", pmABIMajor)
	if err != nil || entry.Version != "1.0.0" {
		t.Fatalf("active release = %q, %v", entry.Version, err)
	}
	first := findPM()
	if first == nil {
		t.Fatal("could not load first PM release")
	}
	defer first.unload()
	if err := upgrade("1.0.2"); err != nil {
		t.Fatal(err)
	}
	if _, err := os.Stat(upgradedLibraryPath(home, "pm", "1.0.0", digest)); err != nil {
		t.Fatal(err)
	}
	latest := findPM()
	if latest == nil {
		t.Fatal("could not load upgraded PM release")
	}
	latest.unload()
}
