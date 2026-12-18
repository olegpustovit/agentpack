package github

import (
	"archive/tar"
	"compress/gzip"
	"fmt"
	"io"
	"os"
	"path"
	"path/filepath"
	"strings"

	"github.com/olegpustovit/agentpack/internal/native"
	"github.com/olegpustovit/agentpack/internal/paths"
)

func CollectRepoRelativePaths(archive io.Reader) (map[string]struct{}, error) {
	paths := make(map[string]struct{})
	err := ScanRepoRelativePaths(archive, func(relative string) { paths[relative] = struct{}{} })
	if err != nil {
		return nil, err
	}
	return paths, nil
}

// ScanRepoRelativePaths visits header names in archive order.
func ScanRepoRelativePaths(archive io.Reader, visit func(string)) error {
	reader, err := tarReader(archive)
	if err != nil {
		return err
	}
	for {
		header, err := reader.Next()
		if err == io.EOF {
			return nil
		}
		if err != nil {
			return fmt.Errorf("read archive: %w", err)
		}
		if relative, ok := repoRelative(header.Name); ok {
			visit(relative)
		}
	}
}

func ExtractTarballWithPrefix(archive io.Reader, prefix, destination string) (int, error) {
	reader, err := tarReader(archive)
	if err != nil {
		return 0, err
	}
	if err := os.MkdirAll(destination, 0o755); err != nil {
		return 0, fmt.Errorf("create archive destination %s: %w", destination, err)
	}
	prefix = strings.Trim(prefix, "/")
	files := 0
	links := make(map[string]bool)
	for {
		header, err := reader.Next()
		if err == io.EOF {
			return files, nil
		}
		if err != nil {
			return 0, fmt.Errorf("read archive: %w", err)
		}
		flags := archiveEntryFlags(header)
		extractRelative, action, planned := native.ArchiveHeader(flags, header.Name, prefix, header.Linkname)
		if planned {
			if action == native.ArchiveSkip {
				continue
			}
		} else {
			relative, ok := repoRelative(header.Name)
			if !ok {
				continue
			}
			extractRelative, ok = stripRepoPrefix(relative, prefix)
			if !ok {
				continue
			}
		}
		output, err := safeExtractPath(destination, extractRelative)
		if err != nil {
			return 0, err
		}
		cleanRelative := path.Clean(extractRelative)
		below := belowLink(links, cleanRelative)
		if !planned {
			action = archiveEntryAction(flags, cleanRelative, header.Linkname, below)
		} else if below {
			continue
		}
		switch action &^ native.ArchiveExecutable {
		case native.ArchiveSkip:
			continue
		case native.ArchiveSymlink:
			if err := os.MkdirAll(filepath.Dir(output), 0o755); err != nil {
				return 0, fmt.Errorf("create archive parent %s: %w", filepath.Dir(output), err)
			}
			if os.Symlink(header.Linkname, output) == nil {
				links[cleanRelative] = true
				files++
				continue
			}
			// Where links cannot be created the entry stays an empty file.
		case native.ArchiveDirectory:
			if err := os.MkdirAll(output, 0o755); err != nil {
				return 0, fmt.Errorf("create archive directory %s: %w", output, err)
			}
			continue
		}
		if err := os.MkdirAll(filepath.Dir(output), 0o755); err != nil {
			return 0, fmt.Errorf("create archive parent %s: %w", filepath.Dir(output), err)
		}
		// Git records only the execute bit; keep it so hook and MCP scripts run.
		permissions := os.FileMode(0o644)
		if action&native.ArchiveExecutable != 0 {
			permissions = 0o755
		}
		file, err := os.OpenFile(output, os.O_CREATE|os.O_TRUNC|os.O_WRONLY, permissions)
		if err != nil {
			return 0, fmt.Errorf("create archive file %s: %w", output, err)
		}
		_, copyErr := io.Copy(file, reader)
		closeErr := file.Close()
		if copyErr != nil || closeErr != nil {
			return 0, fmt.Errorf("write archive file %s: %w", output, firstError(copyErr, closeErr))
		}
		if err := paths.PackageFileMode(output, permissions); err != nil {
			return 0, fmt.Errorf("set archive file mode %s: %w", output, err)
		}
		files++
	}
}

func archiveEntryFlags(header *tar.Header) byte {
	var flags byte
	if header.FileInfo().IsDir() {
		flags |= native.ArchiveIsDirectory
	}
	if header.Typeflag == tar.TypeSymlink {
		flags |= native.ArchiveIsSymlink
	}
	if header.Mode&0o111 != 0 {
		flags |= native.ArchiveIsExecutable
	}
	return flags
}

func archiveEntryAction(flags byte, relative, target string, below bool) native.ArchiveAction {
	if below {
		flags |= native.ArchiveBelowLink
	}
	if parent, ok := archiveLinkParent(relative); ok {
		if action, ok := native.ArchiveEntry(flags, parent, target); ok {
			return action
		}
	}
	if below {
		return native.ArchiveSkip
	}
	if flags&native.ArchiveIsDirectory != 0 {
		return native.ArchiveDirectory
	}
	action := native.ArchiveFile
	if flags&native.ArchiveIsSymlink != 0 && LinkStaysInside(relative, target) {
		action = native.ArchiveSymlink
	}
	if flags&native.ArchiveIsExecutable != 0 {
		action |= native.ArchiveExecutable
	}
	return action
}

// LinkStaysInside reports whether a symbolic link at relative (inside the
// extracted tree) may be created as written. The target must be a clean
// relative path — any ".." only at its start — that still lies inside the
// tree, so that following it, however links are chained, cannot leave the
// tree. Every other link (absolute, or reaching a part of the repository
// that is not extracted) is written as an empty file, as before.
func LinkStaysInside(relative, target string) bool {
	if target == "" || strings.ContainsRune(target, '\\') || strings.ContainsRune(target, 0) || path.IsAbs(target) || filepath.VolumeName(target) != "" {
		return false
	}
	if parent, ok := archiveLinkParent(relative); ok {
		if allowed, checked := native.ArchiveLink(parent, target); checked {
			return allowed
		}
	}
	clean := path.Clean(target)
	if trimmed := strings.TrimRight(target, "/"); trimmed != clean && trimmed != "./"+clean {
		return false
	}
	resolved := path.Join(path.Dir(relative), clean)
	return resolved != ".." && !strings.HasPrefix(resolved, "../")
}

func archiveLinkParent(relative string) (string, bool) {
	parent := path.Dir(relative)
	if parent == "." {
		return "", true
	}
	return parent, !path.IsAbs(parent) && parent != ".." && !strings.HasPrefix(parent, "../")
}

func belowLink(links map[string]bool, relative string) bool {
	for current := path.Dir(relative); current != "." && current != "/"; current = path.Dir(current) {
		if links[current] {
			return true
		}
	}
	return false
}

func PathLooksLikeFile(inRepoPath string) bool {
	base := path.Base(strings.Trim(inRepoPath, "/"))
	return base != "." && base != "SKILL.md" && path.Ext(base) != ""
}

func ParentDirInRepo(inRepoPath string) string {
	return cleanRepoParent(path.Dir(strings.Trim(inRepoPath, "/")))
}

func ChoosePackagePrefix(paths map[string]struct{}, blobPath string, packageRoot func(map[string]struct{}, string) bool) (string, bool) {
	current := path.Dir(strings.Trim(blobPath, "/"))
	for current != "." && current != "/" {
		if packageRoot(paths, current) {
			return current, true
		}
		current = path.Dir(current)
	}
	if packageRoot(paths, "") {
		return "", true
	}
	return "", false
}

func tarReader(input io.Reader) (*tar.Reader, error) {
	gzipReader, err := gzip.NewReader(input)
	if err != nil {
		return nil, fmt.Errorf("decode gzip archive: %w", err)
	}
	return tar.NewReader(gzipReader), nil
}

func repoRelative(name string) (string, bool) {
	name = strings.TrimPrefix(strings.ReplaceAll(name, "\\", "/"), "./")
	_, relative, found := strings.Cut(name, "/")
	return relative, found && relative != ""
}

func stripRepoPrefix(relative, prefix string) (string, bool) {
	relative = strings.TrimSuffix(relative, "/")
	if prefix == "" {
		return relative, relative != ""
	}
	if relative == prefix {
		return "", false
	}
	return strings.CutPrefix(relative, prefix+"/")
}

func safeExtractPath(destination, relative string) (string, error) {
	clean := path.Clean(strings.ReplaceAll(relative, "\\", "/"))
	if clean == ".." || strings.HasPrefix(clean, "../") || path.IsAbs(clean) || clean == "." {
		return "", fmt.Errorf("unsafe path in archive entry (path traversal): %s", relative)
	}
	local := filepath.FromSlash(clean)
	if !filepath.IsLocal(local) {
		return "", fmt.Errorf("unsafe path in archive entry: %s", relative)
	}
	return filepath.Join(destination, local), nil
}

func firstError(errors ...error) error {
	for _, err := range errors {
		if err != nil {
			return err
		}
	}
	return nil
}

// ReadRepoFiles returns the contents of the named repository-relative files
// that the archive holds.
func ReadRepoFiles(archive io.Reader, names ...string) (map[string][]byte, error) {
	reader, err := tarReader(archive)
	if err != nil {
		return nil, err
	}
	wanted := make(map[string]bool, len(names))
	for _, name := range names {
		wanted[name] = true
	}
	found := make(map[string][]byte)
	for len(found) < len(wanted) {
		header, err := reader.Next()
		if err == io.EOF {
			break
		}
		if err != nil {
			return nil, fmt.Errorf("read archive: %w", err)
		}
		relative, ok := repoRelative(header.Name)
		if !ok || !wanted[relative] || header.Typeflag != tar.TypeReg {
			continue
		}
		data, err := io.ReadAll(io.LimitReader(reader, 16<<20))
		if err != nil {
			return nil, fmt.Errorf("read archive file %s: %w", relative, err)
		}
		found[relative] = data
	}
	return found, nil
}
