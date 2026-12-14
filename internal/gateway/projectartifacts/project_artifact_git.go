package projectartifacts

import (
	"bytes"
	"context"
	"errors"
	"io"
	"io/fs"
	"os"
	"path"
	"path/filepath"
	"slices"
	"strconv"
	"strings"

	"github.com/olegpustovit/agentpack/internal/cache"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/registry"
)

var errArtifactGit = errors.New("selected files must be clean, ordinary tracked files")

// Artifact paths are file paths, so Git pathspec interpretation must be literal.
var artifactGitEnv = []string{"GIT_LITERAL_PATHSPECS=1"}

func (g *Service) artifactGitPaths(ctx context.Context, checkout string, files []string, args ...string) (string, error) {
	var out strings.Builder
	for len(files) > 0 {
		count, size := 0, 0
		for count < len(files) && size < 6000 {
			size += len(files[count]) + 1
			count++
		}
		argv := append(append([]string{}, args...), "--")
		argv = append(argv, files[:count]...)
		text, err := network.RunGitInput(ctx, network.GitTimeout, checkout, artifactGitEnv, nil, argv...)
		if err != nil {
			return "", err
		}
		out.WriteString(text)
		files = files[count:]
	}
	return out.String(), nil
}

func (g *Service) artifactGitIndex(ctx context.Context, checkout string, files []string) (string, error) {
	return g.artifactGitPaths(ctx, checkout, files, "ls-files", "--stage", "-z")
}

func artifactGitIdle(checkout string) error {
	for _, marker := range []string{"MERGE_HEAD", "CHERRY_PICK_HEAD", "REVERT_HEAD", "rebase-merge", "rebase-apply", "sequencer", "index.lock"} {
		if _, err := os.Lstat(filepath.Join(checkout, ".git", marker)); !errors.Is(err, os.ErrNotExist) {
			return errArtifactGit
		}
	}
	return nil
}

func (g *Service) cleanArtifactIndex(ctx context.Context, checkout string, files []string) (string, error) {
	if err := artifactGitIdle(checkout); err != nil {
		return "", err
	}
	index, err := g.artifactGitIndex(ctx, checkout, files)
	if err != nil {
		return "", err
	}
	entries, err := artifactIndexEntries(index)
	if err != nil || len(entries) != len(files) {
		return "", errArtifactGit
	}
	for _, file := range files {
		if entries[file] == "" {
			return "", errArtifactGit
		}
	}
	flags, err := g.artifactGitPaths(ctx, checkout, files, "ls-files", "-v", "-z")
	if err != nil {
		return "", err
	}
	for flag := range strings.SplitSeq(flags, "\x00") {
		if flag != "" && !strings.HasPrefix(flag, "H ") {
			return "", errArtifactGit
		}
	}
	for _, args := range [][]string{{"diff", "--cached", "--ita-visible-in-index", "--name-only", "--no-renames", "-z"}, {"diff", "--name-only", "--no-renames", "-z"}} {
		changed, err := g.artifactGitPaths(ctx, checkout, files, args...)
		if err != nil {
			return "", err
		}
		if changed != "" {
			return "", errArtifactGit
		}
	}
	return index, nil
}

func artifactIndexEntries(index string) (map[string]string, error) {
	entries := map[string]string{}
	for entry := range strings.SplitSeq(index, "\x00") {
		if entry == "" {
			continue
		}
		metadata, name, ok := strings.Cut(entry, "\t")
		fields := strings.Fields(metadata)
		if !ok || !cache.PortableTreePath(name) || len(fields) != 3 || (fields[0] != "100644" && fields[0] != "100755") || (len(fields[1]) != 40 && len(fields[1]) != 64) || !cache.IsLibraryHex(fields[1]) || fields[2] != "0" || entries[name] != "" {
			return nil, errArtifactGit
		}
		entries[name] = metadata
	}
	return entries, nil
}

func (g *Service) artifactHeadIndex(ctx context.Context, checkout string, files []string) (map[string]string, error) {
	tree, err := g.artifactGitPaths(ctx, checkout, files, "ls-tree", "-r", "-z", "HEAD")
	if err != nil {
		return nil, err
	}
	result := map[string]string{}
	for record := range strings.SplitSeq(tree, "\x00") {
		if record == "" {
			continue
		}
		metadata, name, ok := strings.Cut(record, "\t")
		fields := strings.Fields(metadata)
		if !ok || len(fields) != 3 || fields[1] != "blob" {
			return nil, errArtifactGit
		}
		result[name] = fields[0] + " " + fields[2] + " 0"
	}
	return result, nil
}

func (g *Service) updateArtifactIndex(ctx context.Context, checkout, before, after string, files []string) error {
	current, err := g.artifactGitIndex(ctx, checkout, files)
	if err != nil {
		return err
	}
	if current == after {
		return nil
	}
	if current != before {
		return registry.ErrPreviewChanged
	}
	for _, index := range []string{before, after} {
		entries, err := artifactIndexEntries(index)
		if err != nil {
			return err
		}
		for name := range entries {
			if _, found := slices.BinarySearch(files, name); !found {
				return errArtifactGit
			}
		}
	}
	format, err := network.GitLine(ctx, checkout, "rev-parse", "--show-object-format")
	if err != nil {
		return err
	}
	zero := strings.Repeat("0", 40)
	if format == "sha256" {
		zero = strings.Repeat("0", 64)
	}
	var update strings.Builder
	for _, name := range files {
		update.WriteString("0 " + zero + "\t" + name + "\x00")
	}
	update.WriteString(after)
	_, err = network.RunGitInput(ctx, network.GitTimeout, checkout, artifactGitEnv, strings.NewReader(update.String()), "update-index", "-z", "--index-info")
	return err
}

type artifactMoveFile struct {
	Path   string      `json:"path"`
	Source string      `json:"source"`
	Mode   fs.FileMode `json:"mode"`
}

func openArtifactParents(root *os.Root, name string, create bool) error {
	if !cache.PortableTreePath(name) {
		return errArtifactGit
	}
	current := ""
	for part := range strings.SplitSeq(path.Dir(name), "/") {
		current = path.Join(current, part)
		if current == "." {
			return errArtifactGit
		}
		info, err := root.Lstat(filepath.FromSlash(current))
		if create && errors.Is(err, fs.ErrNotExist) {
			if err := root.Mkdir(filepath.FromSlash(current), 0o755); err != nil {
				return err
			}
			continue
		}
		if err != nil {
			return err
		}
		if !info.IsDir() {
			return registry.ErrPreviewChanged
		}
	}
	return nil
}

func artifactWorktreeFile(root *os.Root, file artifactMoveFile, data []byte) (bool, error) {
	if err := openArtifactParents(root, file.Path, false); errors.Is(err, fs.ErrNotExist) {
		return false, nil
	} else if err != nil {
		return false, err
	}
	name := filepath.FromSlash(file.Path)
	info, err := root.Lstat(name)
	if errors.Is(err, fs.ErrNotExist) {
		return false, nil
	}
	if err != nil {
		return false, err
	}
	if !info.Mode().IsRegular() || info.Size() != int64(len(data)) || info.Mode().Perm() != file.Mode {
		return false, registry.ErrPreviewChanged
	}
	opened, err := root.Open(name)
	if err != nil {
		return false, err
	}
	defer opened.Close()
	actual, err := opened.Stat()
	if err != nil || !os.SameFile(info, actual) {
		return false, registry.ErrPreviewChanged
	}
	matching, err := io.ReadAll(io.LimitReader(opened, int64(len(data))+1))
	if err != nil {
		return false, err
	}
	if !bytes.Equal(matching, data) {
		return false, registry.ErrPreviewChanged
	}
	return true, nil
}

func writeArtifactWorktreeFile(root *os.Root, file artifactMoveFile, data []byte) error {
	if err := openArtifactParents(root, file.Path, true); err != nil {
		return err
	}
	name := filepath.FromSlash(file.Path)
	out, err := root.OpenFile(name, os.O_WRONLY|os.O_CREATE|os.O_EXCL, file.Mode)
	if err != nil {
		return err
	}
	_, writeErr := out.Write(data)
	return errors.Join(writeErr, out.Chmod(file.Mode), out.Sync(), out.Close())
}

func artifactGitBlob(metadata string) string {
	fields := strings.Fields(metadata)
	return fields[1]
}

func artifactFileMode(metadata string) fs.FileMode {
	value, _ := strconv.ParseUint(strings.Fields(metadata)[0], 8, 32)
	return fs.FileMode(value).Perm()
}
