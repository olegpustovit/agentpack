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
	"reflect"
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

func TestInstalledPM012ArchiveParity(t *testing.T) {
	const probe = "AGENTPACK_TEST_PM_012_INSTALLED"
	if os.Getenv(probe) == "1" {
		checkInstalledPM012Archive(t)
		return
	}
	assets := os.Getenv("AGENTPACK_TEST_PM_012_ASSETS")
	packaged := os.Getenv("AGENTPACK_TEST_PACKAGED_PM")
	if assets == "" && packaged == "" {
		t.Skip("set AGENTPACK_TEST_PACKAGED_PM or AGENTPACK_TEST_PM_012_ASSETS")
	}
	ext := map[string]string{"linux": ".so", "darwin": ".dylib", "windows": ".dll"}[runtime.GOOS]
	if ext == "" || (runtime.GOARCH != "amd64" && runtime.GOARCH != "arm64") ||
		(runtime.GOOS == "windows" && runtime.GOARCH != "amd64") {
		t.Skip("PM 0.1.2 has no asset for this target")
	}
	root := t.TempDir()
	library := filepath.Join(root, "agentpack-libs", "pm", "0.1.2", "libap_pm"+ext)
	if err := os.MkdirAll(filepath.Dir(library), 0o755); err != nil {
		t.Fatal(err)
	}
	exe, err := os.Executable()
	if err != nil {
		t.Fatal(err)
	}
	child := filepath.Join(root, filepath.Base(exe))
	files := [][2]string{
		{exe, child},
	}
	if packaged != "" {
		const libraryDir = "agentpack-libs"
		if err := os.CopyFS(filepath.Join(root, libraryDir, "pm"), os.DirFS(filepath.Join(packaged, libraryDir, "pm"))); err != nil {
			t.Fatal(err)
		}
		files = append(files, [2]string{filepath.Join(packaged, "release-manifest.json"), filepath.Join(root, "release-manifest.json")})
	} else {
		files = append(files,
			[2]string{filepath.Join(assets, "release-manifest.json"), filepath.Join(root, "release-manifest.json")},
			[2]string{filepath.Join(assets, "libap_pm-"+runtime.GOOS+"_"+runtime.GOARCH+ext), library})
	}
	for _, file := range files {
		data, err := os.ReadFile(file[0])
		if err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(file[1], data, 0o755); err != nil {
			t.Fatal(err)
		}
	}
	cmd := exec.CommandContext(t.Context(), child, "-test.v", "-test.run", "^TestInstalledPM012ArchiveParity$")
	cmd.Env = append(os.Environ(), probe+"=1")
	if output, err := cmd.CombinedOutput(); err != nil {
		t.Fatalf("installed PM 0.1.2 probe: %v\n%s", err, output)
	} else {
		t.Logf("%s", output)
	}
}

func checkInstalledPM012Archive(t *testing.T) {
	t.Setenv("AGENTPACK_LIB_PM", "")
	t.Setenv("GITHUB_TOKEN", "offline-fixture") // Bypass gh credential lookup.
	const commit = "1111111111111111111111111111111111111111"
	const expected = "sha256-tree-v2:569086e02924ec7b295bded6da89ddd0c58527fd53db5fb1078879f8510f8122"
	source := githubsource.Source{Owner: "acme", Repo: "parity", Path: "pkg/doc/readme.md", GitRef: commit}
	archive := installedPMTarball(t)
	materialize := func(implementation string) (lockfile.Package, string) {
		t.Helper()
		t.Setenv("AGENTPACK_HOME", t.TempDir())
		t.Setenv("AGENTPACK_IMPL_PM", implementation)
		wantNative := implementation != "go"
		index, checked := native.ArchivePackageRoot([]string{"pkg/doc", "pkg", ""}, []string{"SKILL.md", "pkg/SKILL.md"})
		if checked != wantNative || (checked && index != 1) {
			t.Fatalf("op 12 in %q: index %d, native %t", implementation, index, checked)
		}
		relative, action, checked := native.ArchiveHeader(native.ArchiveIsExecutable, "repo/pkg/doc/run.sh", "pkg", "")
		if checked != wantNative || (checked && (relative != "doc/run.sh" || action != native.ArchiveFile|native.ArchiveExecutable)) {
			t.Fatalf("op 13 in %q: path %q, action %d, native %t", implementation, relative, action, checked)
		}
		if _, _, ok := native.ArchiveHeader(0, "repo/pkg/doc/./readme.md", "pkg", ""); ok {
			t.Fatal("op 13 accepted a header that requires Go path canonicalization")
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
		return pkg, entry
	}
	got, entry := materialize("")
	want, _ := materialize("go")
	if !reflect.DeepEqual(got, want) {
		t.Fatalf("native and fallback packages differ:\n%+v\n%+v", got, want)
	}
	t.Logf("installed PM 0.1.2 and Go materialized the same package at %q (%s)", got.Path, got.ContentHash)
	if runtime.GOOS == "windows" {
		checkInstalledPMWindowsMetadata(t, entry, got)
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
	plan := func(implementation string) staging.PackageTreePlan {
		t.Helper()
		t.Setenv("AGENTPACK_IMPL_PM", implementation)
		result, err := staging.PlanPackageTree(entry, pkg.Module, "demo", mode.ImplicitEffective(), roots, false)
		if err != nil {
			t.Fatal(err)
		}
		return result
	}
	got, fallback := plan(""), plan("go")
	if !reflect.DeepEqual(got, fallback) || !slices.ContainsFunc(got.Files, func(file staging.PlannedPackageFile) bool {
		return file.SourceRelative == "doc/run.sh" && file.ExecuteBits != 0
	}) {
		t.Fatal("Windows staging plans differ or lost the execute stream")
	}
	if _, ok := native.StageFiles(entry); ok {
		t.Fatal("native listing dispatched with forced Go")
	}
	if err := paths.PackageFileMode(filepath.Join(entry, "doc", "run.sh"), 0o644); err != nil {
		t.Fatal(err)
	}
	wantDigest, err := cache.TreeDigest(entry)
	if err != nil || wantDigest == pkg.ContentHash {
		t.Fatalf("Go digest after execute-stream removal = %q, %v", wantDigest, err)
	}
	t.Setenv("AGENTPACK_IMPL_PM", "")
	if digest, err := native.TreeDigest(entry); err != nil || digest != wantDigest {
		t.Fatalf("native digest after execute-stream removal = %q, %v; Go digest %q", digest, err, wantDigest)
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
	t.Log("Windows native listing, execute-stream digest and mismatch, staging-plan parity, and junction fallback passed")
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
