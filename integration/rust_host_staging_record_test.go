package integration

import (
	"io/fs"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/olegpustovit/agentpack/internal/cache"
	"github.com/olegpustovit/agentpack/internal/lockfile"
)

type stagingReplayFile struct {
	Path string `json:"path"`
	Mode uint32 `json:"mode"`
	Body string `json:"body"`
	Link string `json:"link,omitempty"`
}

func captureStagingReplayTree(t *testing.T, directory, prefix string, normalize *strings.Replacer) []stagingReplayFile {
	t.Helper()
	var files []stagingReplayFile
	err := filepath.WalkDir(directory, func(path string, entry fs.DirEntry, err error) error {
		if err != nil || entry.IsDir() {
			return err
		}
		relative, err := filepath.Rel(directory, path)
		if err != nil {
			return err
		}
		file := stagingReplayFile{Path: filepath.ToSlash(filepath.Join(prefix, relative))}
		if entry.Type()&os.ModeSymlink != 0 {
			file.Link, err = os.Readlink(path)
		} else {
			info, statErr := entry.Info()
			if statErr != nil {
				return statErr
			}
			file.Mode = uint32(info.Mode().Perm())
			body, readErr := os.ReadFile(path)
			err = readErr
			file.Body = normalize.Replace(string(body))
		}
		if err == nil {
			files = append(files, file)
		}
		return err
	})
	if err != nil {
		t.Fatal(err)
	}
	return files
}

func recordFrozenInputs(t *testing.T, project, home string, sources map[string]string, base []stagingReplayFile) []stagingReplayFile {
	t.Helper()
	lock, err := lockfile.Load(project)
	if err != nil {
		t.Fatal(err)
	}
	paths := []string{project, "$ROOT/project"}
	for _, entry := range lock.Packages {
		if source := sources[entry.CacheKey]; source != "" {
			mapped := "$ROOT/sources/" + entry.CacheKey
			paths = append(paths, cache.FileURL(source), "file://"+mapped, source, mapped)
		}
	}
	normalize := strings.NewReplacer(paths...)
	files := captureStagingReplayTree(t, project, "project", normalize)
	seen := map[string]bool{}
	for _, entry := range lock.Packages {
		key := entry.CacheKey
		if seen[key] {
			continue
		}
		seen[key] = true
		if source := sources[key]; source != "" {
			files = append(files, captureStagingReplayTree(t, source, filepath.Join("sources", key), normalize)...)
		}
		cached := filepath.Join(home, "cache", key)
		if _, err := os.Stat(cached); err == nil {
			files = append(files, captureStagingReplayTree(t, cached, filepath.Join("home", "cache", key), normalize)...)
		} else if !os.IsNotExist(err) {
			t.Fatal(err)
		}
	}
	previous := make(map[string]stagingReplayFile, len(base))
	for _, file := range base {
		previous[file.Path] = file
	}
	var inputs []stagingReplayFile
	for _, file := range files {
		if previous[file.Path] != file {
			inputs = append(inputs, file)
		}
	}
	recordGoParity(t, "files.json", inputs)
	return files
}
