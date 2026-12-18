//go:build darwin || linux

package integration

import (
	"io/fs"
	"os"
	"path/filepath"
	"strings"
	"testing"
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
