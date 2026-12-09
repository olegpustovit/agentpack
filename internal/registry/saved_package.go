package registry

import (
	"encoding/json"
	"fmt"
	"path"
	"strings"

	"github.com/olegpustovit/agentpack/internal/cache"
	"github.com/olegpustovit/agentpack/internal/lockfile"
	"github.com/olegpustovit/agentpack/internal/obs"
)

const (
	savedTreeType      = "saved-package-tree"
	savedOperationType = "saved-package-operation"
)

type SavedPackageSource struct {
	Checkout string             `json:"checkout"`
	Items    []SavedPackageItem `json:"items"`
}

type SavedPackageItem struct {
	ID          string   `json:"id"`
	Paths       []string `json:"paths"`
	ContentHash string   `json:"content_hash"`
}

type savedTree struct {
	ObjectType  string           `json:"object_type"`
	Schema      int              `json:"schema"`
	ContentHash string           `json:"content_hash"`
	Files       []cache.TreeFile `json:"files"`
}

type savedOperation struct {
	ObjectType string `json:"object_type"`
	Schema     int    `json:"schema"`
	Key        string `json:"key"`
	Request    string `json:"request"`
	Revision   string `json:"revision"`
	Changed    bool   `json:"changed"`
}

func validSavedTree(tree savedTree) bool {
	if tree.Schema != objectSchema || len(tree.Files) == 0 || len(tree.Files) > cache.PortableTreeMaxFiles {
		return false
	}
	paths := make(map[string]string)
	size := 0
	for index, file := range tree.Files {
		size += len(file.Data)
		if size > cache.PortableTreeMaxBytes || file.Data == nil || !cache.PortableTreePath(file.Path) || index > 0 && tree.Files[index-1].Path >= file.Path {
			return false
		}
		if file.Path != ".claude-plugin/plugin.json" && !strings.HasPrefix(file.Path, "skills/") && !strings.HasPrefix(file.Path, "agents/") && !strings.HasPrefix(file.Path, "commands/") {
			return false
		}
		for current := file.Path; current != "."; current = path.Dir(current) {
			name := strings.ToUpper(current)
			if prior, ok := paths[name]; ok && (prior != current || current == file.Path) {
				return false
			}
			if current != file.Path {
				if _, exists := paths[name+"\x00file"]; exists {
					return false
				}
			} else {
				paths[name+"\x00file"] = current
			}
			paths[name] = current
		}
	}
	return cache.TreeFilesDigest(tree.Files) == tree.ContentHash
}

func decodeSavedObject(kind string, data []byte) (bool, error) {
	switch kind {
	case savedTreeType:
		var tree savedTree
		if json.Unmarshal(data, &tree) != nil || !validSavedTree(tree) || !canonicalObject(data, tree) {
			return true, fmt.Errorf("invalid saved Library tree")
		}
	case savedOperationType:
		var operation savedOperation
		if json.Unmarshal(data, &operation) != nil || operation.Schema != objectSchema || !validDigest(operation.Key) || !validDigest(operation.Request) || !validDigest(operation.Revision) || !canonicalObject(data, operation) {
			return true, fmt.Errorf("invalid saved Library operation")
		}
	default:
		return false, nil
	}
	return true, nil
}

func validSavedSource(revision Revision) bool {
	source := revision.SavedPackage
	if source == nil {
		return true
	}
	if !validDigest(source.Checkout) || revision.SourceNode == "" || len(revision.PackageIDs) != 1 || len(source.Items) == 0 || len(source.Items) > cache.PortableTreeMaxFiles {
		return false
	}
	for index, item := range source.Items {
		kind, name, ok := strings.Cut(item.ID, ":")
		if !ok || (kind != "skill" && kind != "command" && kind != "agent") || !cache.PortableTreePath(name) || obs.CredentialShaped(item.ID) || (index > 0 && source.Items[index-1].ID >= item.ID) || len(item.Paths) == 0 || len(item.Paths) > 2 || !strings.HasPrefix(item.ContentHash, lockfile.ContentHashPrefix) || !lockfile.ValidContentHash(item.ContentHash) {
			return false
		}
		suffix := kind + "s/" + name
		if kind != "skill" {
			suffix += ".md"
		}
		for i, sourcePath := range item.Paths {
			if (sourcePath != ".claude/"+suffix && sourcePath != ".agents/"+suffix) || (i > 0 && item.Paths[i-1] >= sourcePath) {
				return false
			}
		}
	}
	return true
}
