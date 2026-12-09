package staging

import (
	"cmp"
	"io"
	"os"
	"path"
	"slices"
	"strings"

	"github.com/olegpustovit/agentpack/internal/artifacts"
	"github.com/olegpustovit/agentpack/internal/cache"
	"github.com/olegpustovit/agentpack/internal/lockfile"
)

type ArtifactDuplicate struct {
	Module string `json:"module"`
	Commit string `json:"commit"`
	Match  string `json:"match"`
}

// ArtifactDuplicates projects checked cache entries into portable item names.
func ArtifactDuplicates(lock lockfile.PackLock, items []ProjectArtifact) (map[string][]ArtifactDuplicate, bool) {
	matches := make(map[string][]ArtifactDuplicate)
	if cache.CheckLockEntries(lock) != nil {
		return matches, false
	}
	byID := make(map[string]ProjectArtifact, len(items))
	for _, item := range items {
		byID[strings.ToUpper(item.ID)] = item
	}
	complete := true
	for _, pkg := range lock.Packages {
		if !strings.HasPrefix(pkg.ContentHash, lockfile.ContentHashPrefix) || pkg.CacheKey == "" || cache.VerifyPackage(pkg) != nil {
			complete = false
			continue
		}
		root, err := cache.EntryDir(pkg.CacheKey)
		if err != nil {
			complete = false
			continue
		}
		groups, ok := packageArtifactGroups(root, pkg, byID)
		complete = complete && ok
		for id, group := range groups {
			if !group.entrypoint {
				continue
			}
			match := "name_collision"
			if !group.incomplete && cache.TreeFilesDigest(group.files) == byID[id].ContentHash {
				match = "exact"
			}
			item := byID[id]
			matches[item.ID] = append(matches[item.ID], ArtifactDuplicate{Module: pkg.Module, Commit: pkg.Commit, Match: match})
		}
	}
	for id := range matches {
		slices.SortFunc(matches[id], func(a, b ArtifactDuplicate) int {
			return cmp.Or(cmp.Compare(a.Module, b.Module), cmp.Compare(a.Commit, b.Commit))
		})
	}
	return matches, complete
}

type portableGroup struct {
	entrypoint, incomplete bool
	files                  []cache.TreeFile
	size                   int
}

func packageArtifactGroups(root string, pkg lockfile.Package, wanted map[string]ProjectArtifact) (map[string]*portableGroup, bool) {
	plugin := pkg.Kind == lockfile.PackagePlugin
	files, err := PackageFiles(root, pkg.Module, plugin)
	if err != nil {
		return nil, false
	}
	groups := map[string]*portableGroup{}
	for _, file := range files {
		virtual := artifacts.StripHarnessPrefix(file.Virtual)
		if !plugin {
			virtual = "skills/" + SkillFolderName(pkg) + "/" + file.Virtual
		}
		component, relative, ok := strings.Cut(virtual, "/")
		if !ok {
			continue
		}
		var id string
		entry := true
		switch component {
		case "skills":
			name, tail, ok := strings.Cut(relative, "/")
			if !ok {
				continue
			}
			id, entry = "skill:"+name, tail == "SKILL.md"
		case "commands", "agents":
			extension := path.Ext(relative)
			if !strings.EqualFold(extension, ".md") && !strings.EqualFold(extension, ".mdc") {
				continue
			}
			id = strings.TrimSuffix(component, "s") + ":" + strings.TrimSuffix(relative, extension)
		default:
			continue
		}
		id = strings.ToUpper(id)
		if _, ok := wanted[id]; !ok {
			continue
		}
		group := groups[id]
		if group == nil {
			group = &portableGroup{}
			groups[id] = group
		}
		if len(group.files) >= cache.PortableTreeMaxFiles {
			group.incomplete = true
			continue
		}
		opened, err := os.Open(file.Path)
		if err != nil {
			return groups, false
		}
		info, statErr := opened.Stat()
		if statErr != nil || !info.Mode().IsRegular() {
			opened.Close()
			return groups, false
		}
		data, err := io.ReadAll(io.LimitReader(opened, int64(cache.PortableTreeMaxBytes-group.size)+1))
		opened.Close()
		if err != nil {
			return groups, false
		}
		if entry {
			parsed, err := artifacts.Parse(virtual, string(data), "")
			if len(data)+group.size <= cache.PortableTreeMaxBytes && (err != nil || parsed == nil) {
				continue
			}
			group.entrypoint = true
		}
		if len(data)+group.size > cache.PortableTreeMaxBytes {
			group.incomplete = true
			continue
		}
		group.size += len(data)
		group.files = append(group.files, cache.TreeFile{Path: virtual, Data: data, Executable: info.Mode()&0o111 != 0})
	}
	for _, group := range groups {
		slices.SortFunc(group.files, func(a, b cache.TreeFile) int { return cmp.Compare(a.Path, b.Path) })
		for i := 1; i < len(group.files); i++ {
			if group.files[i-1].Path == group.files[i].Path {
				group.incomplete = true
			}
		}
	}
	return groups, true
}

// PackageArtifactIDs lists logical item IDs using the source projection used by staging.
func PackageArtifactIDs(pkg lockfile.Package) ([]string, error) {
	root, err := cache.EntryDir(pkg.CacheKey)
	if err != nil {
		return nil, err
	}
	plugin := pkg.Kind == lockfile.PackagePlugin
	files, err := PackageFiles(root, pkg.Module, plugin)
	if err != nil {
		return nil, err
	}
	var ids []string
	for _, file := range files {
		virtual := artifacts.StripHarnessPrefix(file.Virtual)
		if !plugin {
			if file.Virtual != "SKILL.md" {
				continue
			}
			virtual = "skills/" + SkillFolderName(pkg) + "/SKILL.md"
		}
		component, relative, ok := strings.Cut(virtual, "/")
		if !ok {
			continue
		}
		switch component {
		case "skills":
			name, tail, ok := strings.Cut(relative, "/")
			if ok && tail == "SKILL.md" {
				ids = append(ids, "skill:"+name)
			}
		case "agents", "commands":
			extension := path.Ext(relative)
			if strings.EqualFold(extension, ".md") || strings.EqualFold(extension, ".mdc") {
				ids = append(ids, strings.TrimSuffix(component, "s")+":"+strings.TrimSuffix(relative, extension))
			}
		}
	}
	return ids, nil
}
