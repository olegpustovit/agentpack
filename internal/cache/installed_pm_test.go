package cache_test

import (
	"archive/tar"
	"bytes"
	"compress/gzip"
	"fmt"
	"io"
	"net/http"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"slices"
	"testing"

	"github.com/olegpustovit/agentpack/internal/cache"
	githubsource "github.com/olegpustovit/agentpack/internal/github"
	"github.com/olegpustovit/agentpack/internal/harness"
	"github.com/olegpustovit/agentpack/internal/lockfile"
	"github.com/olegpustovit/agentpack/internal/mode"
	"github.com/olegpustovit/agentpack/internal/native"
	"github.com/olegpustovit/agentpack/internal/paths"
	"github.com/olegpustovit/agentpack/internal/staging"
)

func TestPackagedPMArchive(t *testing.T) {
	const probe = "AGENTPACK_TEST_PACKAGED_PM_CHILD"
	if os.Getenv(probe) == "1" {
		checkPackagedPMArchive(t)
		return
	}
	packaged := os.Getenv("AGENTPACK_TEST_PACKAGED_PM")
	if packaged == "" {
		t.Skip("set AGENTPACK_TEST_PACKAGED_PM to the extracted product")
	}
	root := t.TempDir()
	exe, err := os.Executable()
	if err != nil {
		t.Fatal(err)
	}
	child := filepath.Join(root, filepath.Base(exe))
	const libraryDir = "agentpack-libs"
	if err := os.CopyFS(filepath.Join(root, libraryDir, "pm"), os.DirFS(filepath.Join(packaged, libraryDir, "pm"))); err != nil {
		t.Fatal(err)
	}
	for _, file := range [][2]string{
		{exe, child},
		{filepath.Join(packaged, "release-manifest.json"), filepath.Join(root, "release-manifest.json")},
	} {
		data, err := os.ReadFile(file[0])
		if err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(file[1], data, 0o755); err != nil {
			t.Fatal(err)
		}
	}
	cmd := exec.CommandContext(t.Context(), child, "-test.v", "-test.run", "^TestPackagedPMArchive$")
	cmd.Env = append(os.Environ(), probe+"=1")
	if output, err := cmd.CombinedOutput(); err != nil {
		t.Fatalf("packaged PM archive: %v\n%s", err, output)
	} else {
		t.Logf("%s", output)
	}
}

func checkPackagedPMArchive(t *testing.T) {
	t.Setenv("AGENTPACK_LIB_PM", "")
	t.Setenv("GITHUB_TOKEN", "offline-fixture") // Bypass gh credential lookup.
	const commit = "1111111111111111111111111111111111111111"
	const expected = "sha256-tree-v2:569086e02924ec7b295bded6da89ddd0c58527fd53db5fb1078879f8510f8122"
	source := githubsource.Source{Owner: "acme", Repo: "parity", Path: "pkg/doc/readme.md", GitRef: commit}
	archive := installedPMTarball(t)
	t.Setenv("AGENTPACK_HOME", t.TempDir())
	t.Setenv("AGENTPACK_IMPL_PM", "")
	index, checked := native.ArchivePackageRoot([]string{"pkg/doc", "pkg", ""}, []string{"SKILL.md", "pkg/SKILL.md"})
	if !checked || index != 1 {
		t.Fatalf("package root: index %d, native %t", index, checked)
	}
	if relative, action, err := native.ArchiveHeader(native.ArchiveIsExecutable, "repo/pkg/doc/run.sh", "pkg", ""); err != nil || relative != "doc/run.sh" || action != native.ArchiveFile|native.ArchiveExecutable {
		t.Fatalf("executable archive header: %q, %d, %v", relative, action, err)
	}
	if relative, action, err := native.ArchiveHeader(0, "repo/pkg/doc/./readme.md", "pkg", ""); err != nil || relative != "doc/./readme.md" || action != native.ArchiveFile {
		t.Fatalf("archive header with dot component: %q, %d, %v", relative, action, err)
	}
	transport := &installedPMTransport{t: t, archive: archive, wantURL: "https://codeload.github.com/acme/parity/tar.gz/" + commit}
	pkg, err := cache.MaterializeGitHubTree(t.Context(), &http.Client{Transport: transport}, source,
		"https://github.com/acme/parity/blob/"+commit+"/"+source.Path, false)
	if err != nil {
		t.Fatal(err)
	}
	if transport.calls != 1 || pkg.Path != "pkg" || pkg.Kind != lockfile.PackageSkill || pkg.ContentHash != expected {
		t.Fatalf("materialized %+v with %d requests", pkg, transport.calls)
	}
	entry, err := cache.EntryDir(pkg.CacheKey)
	if err != nil {
		t.Fatal(err)
	}
	for path, want := range map[string]string{"doc/run.sh": "#!/bin/sh\nexit 0\n", "doc/readme.md": "new", "doc/fallback.sh": ""} {
		file := filepath.Join(entry, filepath.FromSlash(path))
		info, err := os.Lstat(file)
		if err != nil || !info.Mode().IsRegular() {
			t.Fatalf("%s must be a regular file: %v, %v", path, info, err)
		}
		if data, err := os.ReadFile(file); err != nil || string(data) != want {
			t.Fatalf("%s = %q, %v; want %q", path, data, err, want)
		}
		if executable, err := paths.PackageExecutable(file, info.Mode()); err != nil || executable != (filepath.Ext(path) == ".sh") {
			t.Fatalf("%s executable = %t, %v", path, executable, err)
		}
	}
	t.Logf("packaged PM materialized %q (%s)", pkg.Path, pkg.ContentHash)
	if runtime.GOOS == "windows" {
		checkInstalledPMWindowsMetadata(t, entry, pkg)
	}
}

func checkInstalledPMWindowsMetadata(t *testing.T, entry string, pkg lockfile.Package) {
	t.Helper()
	t.Setenv("AGENTPACK_IMPL_PM", "")
	want := []string{"SKILL.md", "doc/fallback.sh", "doc/readme.md", "doc/run.sh"}
	if files, ok := native.StageFiles(entry); !ok || !slices.Equal(files, want) {
		t.Fatalf("Windows native listing = %q, %t; want %q", files, ok, want)
	}
	if checked, matched := native.VerifyPackage(entry, pkg.ContentHash); !checked || !matched {
		t.Fatalf("Windows native verification = %t, %t", checked, matched)
	}
	roots := []staging.HarnessRoot{{Target: harness.Codex, Path: t.TempDir()}}
	plan, err := staging.PlanPackageTree(entry, pkg.Module, "demo", mode.ImplicitEffective(), roots, false)
	if err != nil {
		t.Fatal(err)
	}
	if !slices.ContainsFunc(plan.Files, func(file staging.PlannedPackageFile) bool {
		return file.SourceRelative == "doc/run.sh" && file.ExecuteBits != 0
	}) {
		t.Fatal("Windows staging plan lost the execute stream")
	}
	if err := paths.PackageFileMode(filepath.Join(entry, "doc", "run.sh"), 0o644); err != nil {
		t.Fatal(err)
	}
	digest, err := native.TreeDigest(entry)
	if err != nil || digest == pkg.ContentHash {
		t.Fatalf("digest after execute-stream removal = %q, %v", digest, err)
	}
	if checked, matched := native.VerifyPackage(entry, pkg.ContentHash); !checked || matched {
		t.Fatalf("Windows execute-stream mismatch = %t, %t", checked, matched)
	}
	junction := filepath.Join(entry, "junction")
	output, err := exec.CommandContext(t.Context(), "cmd", "/c", "mklink", "/J", junction, filepath.Join(entry, "doc")).CombinedOutput()
	if err != nil {
		t.Fatalf("create directory junction: %v: %s", err, output)
	}
	t.Cleanup(func() { _ = os.Remove(junction) })
	if files, ok := native.StageFiles(entry); ok {
		t.Fatalf("native listing accepted a junction: %q", files)
	}
	t.Log("Windows native listing, execute-stream digest and mismatch, the staging plan and directory junction exclusion passed")
}

type installedPMTransport struct {
	t       *testing.T
	archive []byte
	wantURL string
	calls   int
}

func (transport *installedPMTransport) RoundTrip(request *http.Request) (*http.Response, error) {
	transport.t.Helper()
	transport.calls++
	if request.URL.String() != transport.wantURL || transport.calls != 1 {
		transport.t.Fatalf("unexpected archive request %d: %s", transport.calls, request.URL)
	}
	return &http.Response{StatusCode: http.StatusOK, Status: "200 OK", Header: make(http.Header), Body: io.NopCloser(bytes.NewReader(transport.archive)), Request: request}, nil
}

func installedPMTarball(t *testing.T) []byte {
	t.Helper()
	var archive bytes.Buffer
	gz := gzip.NewWriter(&archive)
	writer := tar.NewWriter(gz)
	write := func(name, body, link string, mode int64) {
		t.Helper()
		header := &tar.Header{Name: "repo/" + name, Mode: mode, Size: int64(len(body)), Typeflag: tar.TypeReg}
		if link != "" {
			header.Typeflag, header.Linkname = tar.TypeSymlink, link
		}
		if err := writer.WriteHeader(header); err != nil {
			t.Fatal(err)
		}
		if _, err := io.WriteString(writer, body); err != nil {
			t.Fatal(err)
		}
	}
	write("SKILL.md", "ancestor", "", 0o644)
	for i := range 256 { // The deeper marker lands in a later header batch.
		write(fmt.Sprintf("unselected/%03d", i), "", "", 0o644)
	}
	write("pkg/SKILL.md", "---\nname: demo\ndescription: Offline archive fixture\n---\n", "", 0o644)
	write("pkg/doc/readme.md", "old", "", 0o644)
	write("pkg/doc/./readme.md", "new", "", 0o644)
	write("pkg/doc/run.sh", "#!/bin/sh\nexit 0\n", "", 0o755)
	write("pkg/doc/fallback.sh", "", "/outside", 0o755)
	write("pkg-other/doc/run.sh", "outside", "", 0o644)
	if err := writer.Close(); err != nil {
		t.Fatal(err)
	}
	if err := gz.Close(); err != nil {
		t.Fatal(err)
	}
	return archive.Bytes()
}
