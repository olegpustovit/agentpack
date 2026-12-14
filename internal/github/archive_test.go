package github

import (
	"archive/tar"
	"bytes"
	"compress/gzip"
	"context"
	"errors"
	"fmt"
	"io"
	"maps"
	"os"
	"path/filepath"
	"runtime"
	"slices"
	"strings"
	"testing"

	"github.com/olegpustovit/agentpack/internal/paths"
)

func TestExtractTarballWithPrefixAndCollectPaths(t *testing.T) {
	t.Parallel()
	archive := githubTarball(t, map[string]string{
		"repo-sha/plugins/pkg/SKILL.md": "# Demo",
		"repo-sha/plugins/pkg/extra.md": "extra",
		"repo-sha/elsewhere/file.md":    "skip",
	})
	paths, err := CollectRepoRelativePaths(bytes.NewReader(archive))
	if err != nil {
		t.Fatal(err)
	}
	if _, ok := paths["plugins/pkg/SKILL.md"]; !ok {
		t.Fatalf("paths = %v", paths)
	}
	destination := t.TempDir()
	count, err := ExtractTarballWithPrefix(bytes.NewReader(archive), "plugins/pkg", destination)
	if err != nil || count != 2 {
		t.Fatalf("ExtractTarballWithPrefix() = %d, %v", count, err)
	}
	if body, err := os.ReadFile(filepath.Join(destination, "SKILL.md")); err != nil || string(body) != "# Demo" {
		t.Fatalf("SKILL.md = %q, %v", body, err)
	}
}

// Hook and MCP scripts are run by path, so Git's execute bit must survive.
func TestExtractTarballKeepsTheExecuteBit(t *testing.T) {
	t.Parallel()
	archive := githubTarball(t, map[string]string{"repo-sha/hooks/run.sh": "#!/bin/sh\n", "repo-sha/SKILL.md": "# Demo"})
	destination := t.TempDir()
	if _, err := ExtractTarballWithPrefix(bytes.NewReader(archive), "", destination); err != nil {
		t.Fatal(err)
	}
	for name, want := range map[string]bool{"hooks/run.sh": true, "SKILL.md": false} {
		file := filepath.Join(destination, name)
		info, err := os.Stat(file)
		if err != nil {
			t.Fatal(err)
		}
		if got, err := paths.PackageExecutable(file, info.Mode()); err != nil || got != want {
			t.Fatalf("%s executable = %t, %v; want %t", name, got, err, want)
		}
	}
}

func TestArchiveEntryOrderAndExecutableFallback(t *testing.T) {
	t.Parallel()
	var archive bytes.Buffer
	gz := gzip.NewWriter(&archive)
	tw := tar.NewWriter(gz)
	entries := []struct {
		name, body, link string
		mode             int64
	}{
		{"scripts/run.sh", "old", "", 0o644},
		{"scripts/./run.sh", "new", "", 0o755},
		{"scripts/fallback.sh", "", "/missing", 0o755},
	}
	expected := map[string]string{"run.sh": "new", "fallback.sh": ""}
	if runtime.GOOS == "windows" {
		volumeEntry := entries[len(entries)-1]
		volumeEntry.name, volumeEntry.link = "scripts/volume.sh", "C:README.md"
		entries = append(entries, volumeEntry)
		expected["volume.sh"] = ""
	}
	for _, entry := range entries {
		header := &tar.Header{Name: "repo/pkg/" + entry.name, Mode: entry.mode, Size: int64(len(entry.body))}
		if entry.link != "" {
			header.Typeflag, header.Linkname = tar.TypeSymlink, entry.link
		}
		if err := tw.WriteHeader(header); err != nil {
			t.Fatal(err)
		}
		if _, err := io.WriteString(tw, entry.body); err != nil {
			t.Fatal(err)
		}
	}
	if err := tw.Close(); err != nil {
		t.Fatal(err)
	}
	if err := gz.Close(); err != nil {
		t.Fatal(err)
	}
	destination := t.TempDir()
	if count, err := ExtractTarballWithPrefix(bytes.NewReader(archive.Bytes()), "pkg", destination); err != nil || count != len(entries) {
		t.Fatalf("extract = %d, %v; want %d files", count, err, len(entries))
	}
	for name, want := range expected {
		file := filepath.Join(destination, "scripts", name)
		info, err := os.Lstat(file)
		if err != nil || !info.Mode().IsRegular() {
			t.Fatalf("%s is not a regular file: %v, %v", name, info, err)
		}
		if data, err := os.ReadFile(file); err != nil || string(data) != want {
			t.Fatalf("%s = %q, %v; want %q", name, data, err, want)
		}
		if exec, err := paths.PackageExecutable(file, info.Mode()); err != nil || !exec {
			t.Fatalf("%s executable = %t, %v", name, exec, err)
		}
	}
}

func TestExtractTarballSkipsDirectoryEntryAtSelectedPrefix(t *testing.T) {
	t.Parallel()
	var compressed bytes.Buffer
	gzipWriter := gzip.NewWriter(&compressed)
	tarWriter := tar.NewWriter(gzipWriter)
	for _, header := range []*tar.Header{
		{Name: "repo-sha/plugins/pkg/", Typeflag: tar.TypeDir, Mode: 0o755},
		{Name: "repo-sha/plugins/pkg/SKILL.md", Mode: 0o644, Size: 6},
	} {
		if err := tarWriter.WriteHeader(header); err != nil {
			t.Fatal(err)
		}
		if header.Size != 0 {
			if _, err := tarWriter.Write([]byte("# Demo")); err != nil {
				t.Fatal(err)
			}
		}
	}
	if err := tarWriter.Close(); err != nil {
		t.Fatal(err)
	}
	if err := gzipWriter.Close(); err != nil {
		t.Fatal(err)
	}
	destination := t.TempDir()
	count, err := ExtractTarballWithPrefix(bytes.NewReader(compressed.Bytes()), "plugins/pkg", destination)
	if err != nil || count != 1 {
		t.Fatalf("ExtractTarballWithPrefix() = %d, %v", count, err)
	}
}

func TestArchivePathHelpers(t *testing.T) {
	t.Parallel()
	paths := map[string]struct{}{"plugins/demo/.claude-plugin/plugin.json": {}}
	root := func(paths map[string]struct{}, directory string) bool {
		_, ok := paths[directory+"/.claude-plugin/plugin.json"]
		return ok
	}
	prefix, ok := ChoosePackagePrefix(paths, "plugins/demo/agents/a.md", root)
	if !ok || prefix != "plugins/demo" {
		t.Fatalf("ChoosePackagePrefix() = %q, %v", prefix, ok)
	}
	if !PathLooksLikeFile("plugins/demo/agents/a.md") || PathLooksLikeFile("skills/demo/SKILL.md") {
		t.Fatal("file path detection mismatch")
	}
	if _, err := safeExtractPath(t.TempDir(), "../../escape"); err == nil {
		t.Fatal("expected traversal rejection")
	}
}

func githubTarball(t testing.TB, files map[string]string) []byte {
	t.Helper()
	var compressed bytes.Buffer
	gzipWriter := gzip.NewWriter(&compressed)
	tarWriter := tar.NewWriter(gzipWriter)
	for _, name := range slices.Sorted(maps.Keys(files)) {
		body := files[name]
		header := &tar.Header{Name: name, Mode: 0o644, Size: int64(len(body))}
		if filepath.Ext(name) == ".sh" {
			header.Mode = 0o755
		}
		if err := tarWriter.WriteHeader(header); err != nil {
			t.Fatal(err)
		}
		if _, err := tarWriter.Write([]byte(body)); err != nil {
			t.Fatal(err)
		}
	}
	if err := tarWriter.Close(); err != nil {
		t.Fatal(err)
	}
	if err := gzipWriter.Close(); err != nil {
		t.Fatal(err)
	}
	return compressed.Bytes()
}

func TestExtractTarballKeepsOnlyLinksThatStayInsideTheExtractedTree(t *testing.T) {
	if runtime.GOOS == "windows" {
		t.Skip("symbolic links need privileges on Windows")
	}
	t.Parallel()
	var compressed bytes.Buffer
	gzipWriter := gzip.NewWriter(&compressed)
	tarWriter := tar.NewWriter(gzipWriter)
	entries := []struct{ name, body, link string }{
		{name: "repo-sha/pkg/engineering/skills/devops/SKILL.md", body: "# DevOps"},
		{name: "repo-sha/pkg/.codex/skills/devops", link: "../../engineering/skills/devops"},
		{name: "repo-sha/pkg/.codex/skills/slash", link: "../../engineering/skills/devops/"},
		{name: "repo-sha/pkg/.codex/skills/up", link: "../../../shared"},
		{name: "repo-sha/pkg/.codex/skills/absolute", link: "/etc"},
		{name: "repo-sha/pkg/.codex/skills/unclean", link: "devops/../../../../outside"},
		{name: "repo-sha/pkg/.codex/skills/devops/planted.md", body: "written through a link"},
		{name: "repo-sha/shared/SKILL.md", body: "# Shared"},
	}
	for _, entry := range entries {
		header := &tar.Header{Name: entry.name, Mode: 0o644, Size: int64(len(entry.body))}
		if entry.link != "" {
			header.Typeflag, header.Linkname, header.Mode = tar.TypeSymlink, entry.link, 0o777
		}
		if err := tarWriter.WriteHeader(header); err != nil {
			t.Fatal(err)
		}
		if _, err := tarWriter.Write([]byte(entry.body)); err != nil {
			t.Fatal(err)
		}
	}
	if err := tarWriter.Close(); err != nil {
		t.Fatal(err)
	}
	if err := gzipWriter.Close(); err != nil {
		t.Fatal(err)
	}
	destination := t.TempDir()
	if _, err := ExtractTarballWithPrefix(bytes.NewReader(compressed.Bytes()), "pkg", destination); err != nil {
		t.Fatal(err)
	}
	for _, name := range []string{"devops", "slash"} {
		if body, err := os.ReadFile(filepath.Join(destination, ".codex", "skills", name, "SKILL.md")); err != nil || string(body) != "# DevOps" {
			t.Fatalf("%s through its link = %q, %v", name, body, err)
		}
	}
	for _, name := range []string{"up", "absolute", "unclean"} {
		info, err := os.Lstat(filepath.Join(destination, ".codex", "skills", name))
		if err != nil || !info.Mode().IsRegular() || info.Size() != 0 {
			t.Fatalf("%s must stay an empty file, got %v, %v", name, info, err)
		}
	}
	if _, err := os.Stat(filepath.Join(destination, "engineering", "skills", "devops", "planted.md")); err == nil {
		t.Fatal("an archive entry was written through a link")
	}
}

func TestExtractTarballCanonicalizesPathsWithinPrefix(t *testing.T) {
	archive := githubTarball(t, map[string]string{
		"./repo-sha/pkg/scripts/./old/../run.sh": "run",
		"repo-sha/pkg/docs//readme.md":           "docs",
		"repo-sha/pkg-other/ignored.md":          "ignored",
	})
	destination := t.TempDir()
	count, err := ExtractTarballWithPrefix(bytes.NewReader(archive), "/pkg/", destination)
	if err != nil || count != 2 {
		t.Fatalf("extract = %d, %v; want two files", count, err)
	}
	for path, want := range map[string]string{"scripts/run.sh": "run", "docs/readme.md": "docs"} {
		body, err := os.ReadFile(filepath.Join(destination, filepath.FromSlash(path)))
		if err != nil || string(body) != want {
			t.Fatalf("%s = %q, %v; want %q", path, body, err, want)
		}
	}
}

func TestExtractTarballReportsCancellationDuringPayload(t *testing.T) {
	var compressed bytes.Buffer
	gz, err := gzip.NewWriterLevel(&compressed, gzip.NoCompression)
	if err != nil {
		t.Fatal(err)
	}
	w := tar.NewWriter(gz)
	body := strings.Repeat("a", 128<<10)
	if err := w.WriteHeader(&tar.Header{Name: "repo/pkg/payload.txt", Size: int64(len(body)), Mode: 0o644}); err != nil {
		t.Fatal(err)
	}
	if _, err := io.WriteString(w, body); err != nil {
		t.Fatal(err)
	}
	if err := w.Close(); err != nil {
		t.Fatal(err)
	}
	if err := gz.Close(); err != nil {
		t.Fatal(err)
	}
	input := io.MultiReader(bytes.NewReader(compressed.Bytes()[:64<<10]), archiveCanceledReader{})
	_, err = ExtractTarballWithPrefix(input, "pkg", t.TempDir())
	if !errors.Is(err, context.Canceled) || !strings.Contains(err.Error(), "write archive file") {
		t.Fatalf("extract error = %v; want payload cancellation", err)
	}
}

type archiveCanceledReader struct{}

func (archiveCanceledReader) Read([]byte) (int, error) { return 0, context.Canceled }

func BenchmarkExtractTarballWithPrefix(b *testing.B) {
	files := make(map[string]string, 2200)
	for skill := range 200 {
		for file := range 10 {
			ext := ".md"
			if file == 9 {
				ext = ".sh"
			}
			files[fmt.Sprintf("repo-sha/plugins/pkg/skills/skill-%03d/file-%02d%s", skill, file, ext)] = strings.Repeat("Package content with markdown and support scripts\n", 24)
		}
		files[fmt.Sprintf("repo-sha/other/file-%03d.md", skill)] = "outside the selected package"
	}
	archive := githubTarball(b, files)
	destination := filepath.Join(b.TempDir(), "unpacked")
	b.ResetTimer()
	for range b.N {
		if count, err := ExtractTarballWithPrefix(bytes.NewReader(archive), "plugins/pkg", destination); err != nil || count != 2000 {
			b.Fatalf("extract = %d, %v; want 2000 files", count, err)
		}
		b.StopTimer()
		if err := os.RemoveAll(destination); err != nil {
			b.Fatal(err)
		}
		b.StartTimer()
	}
}
