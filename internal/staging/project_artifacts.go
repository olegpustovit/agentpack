package staging

import (
	"cmp"
	"errors"
	"fmt"
	"io"
	"io/fs"
	"os"
	"path"
	"path/filepath"
	"slices"
	"strings"

	"github.com/olegpustovit/agentpack/internal/artifacts"
	"github.com/olegpustovit/agentpack/internal/cache"
)

const (
	ProjectPackageMaxBytes = 1 << 20
	ProjectPackageMaxFiles = 512
)

type ProjectArtifact struct {
	ID          string            `json:"id"`
	Kind        string            `json:"kind"`
	Name        string            `json:"name"`
	Paths       []string          `json:"paths"`
	ContentHash string            `json:"content_hash,omitempty"`
	Blockers    []ArtifactBlocker `json:"blockers"`
	Files       []cache.TreeFile  `json:"-"`
}

type ArtifactBlocker struct {
	Code   string `json:"code"`
	Path   string `json:"path"`
	Target string `json:"target,omitempty"`
}

// PortableArtifactPath checks a slash-separated package path on every host.
func PortableArtifactPath(name string) bool {
	if !fs.ValidPath(name) || name == "." || len(name) > 512 || strings.Count(name, "/") >= 32 {
		return false
	}
	for part := range strings.SplitSeq(name, "/") {
		if len(part) > 255 || strings.TrimRight(part, " .") != part || strings.ContainsAny(part, `<>:"\|?*`) || strings.ContainsFunc(part, func(r rune) bool { return r < 32 }) {
			return false
		}
		stem, _, _ := strings.Cut(strings.ToUpper(part), ".")
		switch strings.TrimRight(stem, " ") {
		case "CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9", "COM¹", "COM²", "COM³", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9", "LPT¹", "LPT²", "LPT³":
			return false
		}
		if strings.EqualFold(part, ".git") {
			return false
		}
	}
	return true
}

// DiscoverProjectArtifacts inventories physical copies in the selected checkout.
func DiscoverProjectArtifacts(directory string) ([]ProjectArtifact, error) {
	root, err := os.OpenRoot(directory)
	if err != nil {
		return nil, err
	}
	defer root.Close()
	items := make(map[string]*ProjectArtifact)
	var ignoredPaths []string
	nodes, readBytes := 0, 0
	for _, prefix := range []string{".agents", ".claude"} {
		for i, component := range []string{"skills", "commands", "agents"} {
			kind := artifacts.Kind(i).Word()
			base := path.Join(prefix, component)
			filesystem := root.FS()
			for _, ancestor := range []string{prefix, base} {
				info, err := root.Lstat(ancestor)
				if errors.Is(err, fs.ErrNotExist) {
					filesystem = nil
					break
				}
				if err != nil {
					return nil, err
				}
				if info.IsDir() {
					continue
				}
				if ancestor == ".agents/skills" && info.Mode()&fs.ModeSymlink != 0 && projectSkillAlias(root) {
					filesystem = nil
					break
				}
				id := kind + ":" + ancestor
				items[id] = &ProjectArtifact{ID: id, Kind: kind, Name: ancestor, Paths: []string{ancestor}, Blockers: []ArtifactBlocker{{Code: "unsafe_root", Path: ancestor}}}
				filesystem = nil
				break
			}
			if filesystem == nil {
				continue
			}
			err := fs.WalkDir(filesystem, base, func(name string, entry fs.DirEntry, walkErr error) error {
				if walkErr != nil {
					return walkErr
				}
				nodes++
				if nodes > 16384 {
					return fmt.Errorf("project artifact inventory exceeds 16384 entries")
				}
				if name == base {
					return nil
				}
				tail := strings.TrimPrefix(name, base+"/")
				if strings.Count(tail, "/") >= 32 {
					return fmt.Errorf("project artifact nesting exceeds 32 levels")
				}
				portable := path.Join(component, tail)
				entrypoint := name
				if i == 0 && entry.IsDir() {
					entrypoint = path.Join(name, "SKILL.md")
					if _, err := root.Lstat(entrypoint); errors.Is(err, fs.ErrNotExist) {
						return fs.SkipDir
					} else if err != nil {
						return err
					}
				} else if entry.IsDir() {
					return nil
				} else if i == 0 && entry.Type()&fs.ModeSymlink == 0 || i != 0 && !strings.HasSuffix(tail, ".md") && entry.Type()&fs.ModeSymlink == 0 {
					return nil
				}
				id := kind + ":" + strings.TrimSuffix(tail, ".md")
				if i == 0 {
					id = kind + ":" + tail
				}
				item := ProjectArtifact{ID: id, Kind: kind, Name: strings.TrimPrefix(id, kind+":"), Paths: []string{name}, Blockers: []ArtifactBlocker{}}
				limit := ProjectPackageMaxBytes
				seen := map[string]string{}
				capture := func(file string, e fs.DirEntry, err error) error {
					if err != nil {
						return err
					}
					nodes++
					if nodes > 16384 {
						return fmt.Errorf("project artifact inventory exceeds 16384 entries")
					}
					destination := portable + strings.TrimPrefix(file, name)
					folded := strings.ToUpper(destination)
					if !PortableArtifactPath(destination) {
						item.block("invalid_path", file, "")
						if e.IsDir() {
							return fs.SkipDir
						}
						return nil
					}
					if prior, ok := seen[folded]; ok && prior != destination {
						item.block("case_collision", file, prior)
					}
					seen[folded] = destination
					if e.IsDir() {
						return nil
					}
					if !e.Type().IsRegular() {
						item.block("unsupported_file", file, "")
						return nil
					}
					ignoredPaths = append(ignoredPaths, filepath.FromSlash(file))
					if len(item.Files) >= ProjectPackageMaxFiles || limit <= 0 {
						item.block("too_large", file, "")
						return nil
					}
					data, info, err := readArtifactFile(root, file, limit)
					if err != nil {
						return err
					}
					if len(data) > limit {
						item.block("too_large", file, "")
						return nil
					}
					limit -= len(data)
					readBytes += len(data)
					if readBytes > 32*ProjectPackageMaxBytes {
						return fmt.Errorf("project artifact inventory exceeds 32 MiB")
					}
					item.Files = append(item.Files, cache.TreeFile{Path: destination, Data: data, Executable: info.Mode()&0o111 != 0})
					if file == entrypoint {
						entryPath := portable
						if i == 0 {
							entryPath += "/SKILL.md"
						}
						parsed, err := artifacts.Parse(entryPath, string(data), "")
						if err != nil || parsed == nil {
							item.block("invalid_entrypoint", file, "")
						}
					}
					return nil
				}
				if entry.IsDir() {
					err = fs.WalkDir(filesystem, name, capture)
				} else {
					err = capture(name, entry, nil)
				}
				if err != nil {
					return err
				}
				slices.SortFunc(item.Files, func(a, b cache.TreeFile) int { return cmp.Compare(a.Path, b.Path) })
				item.checkReferences(name, portable)
				item.ContentHash = cache.TreeFilesDigest(item.Files)
				if len(item.Blockers) != 0 {
					item.ContentHash = ""
				}
				if prior := items[id]; prior != nil {
					prior.Paths = append(prior.Paths, name)
					prior.Blockers = append(prior.Blockers, item.Blockers...)
					if prior.ContentHash != item.ContentHash {
						prior.block("divergent_mirrors", name, "")
						prior.ContentHash = ""
					}
				} else {
					items[id] = &item
				}
				if entry.IsDir() {
					return fs.SkipDir
				}
				return nil
			})
			if err != nil {
				return nil, err
			}
		}
	}
	ignored, err := cache.IgnoredFiles(directory, ignoredPaths)
	if err != nil {
		return nil, err
	}
	result := make([]ProjectArtifact, 0, len(items))
	folded := make(map[string]*ProjectArtifact)
	for _, item := range items {
		for _, source := range item.Paths {
			for _, file := range item.Files {
				location := source
				if item.Kind == "skill" {
					location = source + strings.TrimPrefix(file.Path, "skills/"+item.Name)
				}
				if _, ok := ignored[filepath.FromSlash(location)]; ok {
					item.block("ignored_file", location, "")
				}
			}
		}
		key := strings.ToUpper(item.ID)
		if prior := folded[key]; prior != nil {
			prior.block("case_collision", prior.Paths[0], "")
			item.block("case_collision", item.Paths[0], "")
		} else {
			folded[key] = item
		}
	}
	for _, item := range items {
		if len(item.Blockers) != 0 {
			item.ContentHash = ""
			item.Files = nil
		}
		result = append(result, *item)
	}
	slices.SortFunc(result, func(a, b ProjectArtifact) int { return cmp.Compare(a.ID, b.ID) })
	return result, nil
}

func projectSkillAlias(root *os.Root) bool {
	link, err := root.Readlink(".agents/skills")
	if err != nil {
		return false
	}
	if !filepath.IsAbs(link) {
		link = filepath.Join(root.Name(), ".agents", link)
	}
	if filepath.Clean(link) != filepath.Join(root.Name(), ".claude", "skills") {
		return false
	}
	for _, dir := range []string{".claude", ".claude/skills"} {
		info, err := root.Lstat(dir)
		if err != nil || !info.IsDir() {
			return false
		}
	}
	return true
}

func readArtifactFile(root *os.Root, name string, limit int) ([]byte, fs.FileInfo, error) {
	for ancestor := path.Dir(name); ancestor != "."; ancestor = path.Dir(ancestor) {
		info, err := root.Lstat(ancestor)
		if err != nil || !info.IsDir() {
			return nil, nil, fmt.Errorf("artifact directory changed during inventory")
		}
	}
	before, err := root.Lstat(name)
	if err != nil || !before.Mode().IsRegular() {
		return nil, nil, fmt.Errorf("artifact changed during inventory")
	}
	file, err := root.Open(name)
	if err != nil {
		return nil, nil, err
	}
	defer file.Close()
	after, err := file.Stat()
	if err != nil || !os.SameFile(before, after) {
		return nil, nil, fmt.Errorf("artifact changed during inventory")
	}
	data, err := io.ReadAll(io.LimitReader(file, int64(limit)+1))
	return data, after, err
}

func (item *ProjectArtifact) block(code, file, target string) {
	b := ArtifactBlocker{Code: code, Path: file, Target: target}
	if !slices.Contains(item.Blockers, b) {
		item.Blockers = append(item.Blockers, b)
	}
}

func (item *ProjectArtifact) checkReferences(source, portable string) {
	captured := make(map[string]bool, len(item.Files))
	physical := func(file cache.TreeFile) string { return source + strings.TrimPrefix(file.Path, portable) }
	for _, file := range item.Files {
		captured[physical(file)] = true
	}
	for _, file := range item.Files {
		if !strings.EqualFold(path.Ext(file.Path), ".md") {
			continue
		}
		name := physical(file)
		artifacts.LocalReferences(file.Data, func(target, relative string, checkoutRelative bool) {
			location := path.Clean(relative)
			if !checkoutRelative {
				location = path.Join(path.Dir(name), relative)
			}
			if path.IsAbs(relative) || strings.Contains(relative, "\\") || !captured[location] {
				item.block("outside_reference", name, target)
			}
		})
	}
}
