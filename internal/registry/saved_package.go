package registry

import (
	"bytes"
	"context"
	"crypto/sha256"
	"database/sql"
	"encoding/json"
	"errors"
	"fmt"
	"github.com/olegpustovit/agentpack/internal/paths"
	"github.com/olegpustovit/agentpack/internal/state"
	"os"
	"path"
	"path/filepath"
	"regexp"
	"slices"
	"strings"
	"time"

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
	manifests := 0
	var name string
	size := 0
	for index, file := range tree.Files {
		size += len(file.Data)
		if size > cache.PortableTreeMaxBytes || file.Data == nil || !cache.PortableTreePath(file.Path) || index > 0 && tree.Files[index-1].Path >= file.Path {
			return false
		}
		if !savedManifestPath(file.Path) && !strings.HasPrefix(file.Path, "skills/") && !strings.HasPrefix(file.Path, "agents/") && !strings.HasPrefix(file.Path, "commands/") {
			return false
		}
		if savedManifestPath(file.Path) {
			plugin, ok := readSavedManifest(file)
			if !ok || (name != "" && name != plugin) {
				return false
			}
			name = plugin
			manifests++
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
	return manifests == 3 && len(tree.Files) > manifests && cache.TreeFilesDigest(tree.Files) == tree.ContentHash
}

// The normalized stubs must never carry hook or MCP configuration.
func readSavedManifest(file cache.TreeFile) (string, bool) {
	var manifest struct {
		Name        string
		Version     string
		Description string
		DisplayName string
	}
	dec := json.NewDecoder(bytes.NewReader(file.Data))
	dec.DisallowUnknownFields()
	if dec.Decode(&manifest) != nil || !json.Valid(file.Data) || !ValidSavedPackageName(manifest.Name) || file.Executable || manifest.Description != "" {
		return "", false
	}
	switch file.Path {
	case ".claude-plugin/plugin.json":
		return manifest.Name, manifest.Version == "" && manifest.DisplayName == ""
	case ".cursor-plugin/plugin.json":
		return manifest.Name, manifest.Version == "1.0.0" && manifest.DisplayName == manifest.Name
	default:
		return manifest.Name, manifest.Version == "1.0.0" && manifest.DisplayName == ""
	}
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

var (
	ErrSavedNameTaken   = errors.New("Library package name already taken")
	ErrSavedRemoved     = errors.New("Library package removed")
	ErrSavedUnavailable = errors.New("Library revision unavailable; retry after replication")
	ErrSavedTooLarge    = errors.New("Library package exceeds the file or byte limit")
	ErrSavedIntegrity   = errors.New("saved Library package failed verification")
	ErrSavedInput       = errors.New("invalid saved Library package")
)

var savedName = regexp.MustCompile("^[a-z][a-z0-9]*(?:-[a-z0-9]+)*$")

func ValidSavedPackageName(name string) bool {
	return len(name) <= 48 && savedName.MatchString(name) && !obs.CredentialShaped(name)
}

func savedManifestPath(path string) bool {
	return path == ".claude-plugin/plugin.json" || path == ".codex-plugin/plugin.json" || path == ".cursor-plugin/plugin.json"
}

type SavePackageInput struct {
	ID, ExpectedRevision, Name, Node, Directory, Operation, RequestDigest string
	Source                                                                SavedPackageSource
	Files                                                                 []cache.TreeFile
}

type SavedPackage struct {
	ID          string `json:"id"`
	Module      string `json:"module"`
	Name        string `json:"name"`
	Revision    string `json:"revision"`
	Commit      string `json:"commit"`
	CacheKey    string `json:"cache_key"`
	ContentHash string `json:"content_hash"`
	Spec        string `json:"spec"`
	Changed     bool   `json:"changed"`
}

func (s *Store) SavePackage(ctx context.Context, in SavePackageInput) (SavedPackage, error) {
	var result SavedPackage
	if len(in.Operation) != 32 || !cache.IsLibraryHex(in.Operation) || !validDigest(in.RequestDigest) || in.Node == "" || redactMetadata(in.Directory) != in.Directory || in.Directory == "" || (in.ID == "") == (in.Name == "") || (in.ID != "" && !validDigest(in.ExpectedRevision)) || (in.ID == "" && in.ExpectedRevision != "") {
		return result, ErrSavedInput
	}
	if in.ID != "" {
		if _, ok := cache.LibraryID(cache.LibraryModulePrefix + in.ID); !ok {
			return result, ErrSavedInput
		}
	} else if !ValidSavedPackageName(in.Name) {
		return result, ErrSavedInput
	}
	key := savedOperationKey(in)
	err := s.withLock(func() error {
		if prior, ok, err := s.ReplaySavedPackage(in); ok || err != nil {
			result = prior
			return err
		}
		idx, err := s.readIndex()
		if err != nil {
			return err
		}
		id, name := in.ID, in.Name
		var parent Revision
		if id == "" {
			for _, pack := range idx.Agentpacks {
				if pack.saved && pack.Name == name {
					return ErrSavedNameTaken
				}
			}
			id, err = randomID()
			if err != nil {
				return err
			}
		} else {
			if _, deleted, err := s.tombstoneFor(id); err != nil {
				return err
			} else if deleted {
				return ErrSavedRemoved
			}
			pack := idx.Agentpacks[id]
			if !pack.saved || len(pack.Heads) != 1 || pack.Heads[0] != in.ExpectedRevision {
				return ErrPreviewChanged
			}
			name = pack.Name
			parent, err = s.readRevision(in.ExpectedRevision)
			if err != nil {
				return err
			}
			if parent.SourceNode != in.Node || parent.Project != in.Directory || parent.SavedPackage == nil || parent.SavedPackage.Checkout != in.Source.Checkout {
				return ErrPreviewChanged
			}
		}
		tree, err := normalizedSavedTree(name, in.Files)
		if err != nil {
			return err
		}
		treeID, treeBytes, err := encodeSavedObject(tree)
		if err != nil {
			return err
		}
		pin := cache.LibraryPackage(id, treeID, name, tree.ContentHash)
		pin.Direct = true
		packageRecord := Package{Schema: objectSchema, Module: pin.Module, Direct: true, Commit: pin.Commit, ContentHash: pin.ContentHash, Kind: string(pin.Kind), URL: pin.URL, Owner: pin.Owner, Repo: pin.Repo, CacheKey: pin.CacheKey, Name: pin.Name, SourceNode: in.Node, Project: in.Directory}
		packageID, packageBytes, err := encodeSavedObject(packageRecord)
		if err != nil {
			return err
		}
		now := time.Now().UTC()
		revision := Revision{SavedPackage: &in.Source, Schema: objectSchema, AgentpackID: id, SourceNode: in.Node, Project: in.Directory, CreatedAt: now, PackageIDs: []string{packageID}}
		if !validSavedSource(revision) {
			return ErrSavedInput
		}
		if parent.ID != "" {
			revision.ParentIDs = []string{parent.ID}
		}
		data, err := savedSnapshot(pin)
		if err != nil {
			return err
		}
		revision.Lock = string(data)
		revision.Manifest = fmt.Sprintf("[dependencies]\n%q = { commit = %q }\n", pin.Module, pin.Commit)
		revID, revBytes, err := encodeSavedObject(revision)
		if err != nil {
			return err
		}
		changed := parent.ID == "" || packageID != parent.PackageIDs[0] || !slices.EqualFunc(in.Source.Items, parent.SavedPackage.Items, func(a, b SavedPackageItem) bool {
			return a.ID == b.ID && a.ContentHash == b.ContentHash && slices.Equal(a.Paths, b.Paths)
		})
		if !changed {
			revID = parent.ID
		}
		receipt := savedOperation{ObjectType: savedOperationType, Schema: objectSchema, Key: key, Request: in.RequestDigest, Revision: revID, Changed: changed}
		receiptID, receiptBytes, err := encodeSavedObject(receipt)
		if err != nil {
			return err
		}
		err = state.Transaction(ctx, s.sql.DB, func(tx *sql.Tx) error {
			if changed {
				if err := storeRegistryObject(tx, "registry_objects", treeID, treeBytes); err != nil {
					return err
				}
				if err := storeRegistryObject(tx, "registry_objects", packageID, packageBytes); err != nil {
					return err
				}
				if err := storeRegistryObject(tx, "registry_objects", revID, revBytes); err != nil {
					return err
				}
				if parent.ID == "" {
					nameRecord := nameRevision{ObjectType: nameObjectType, Schema: objectSchema, Agentpack: id, Name: name, Node: in.Node, CreatedAt: now}
					nameID, nameBytes, err := encodeSavedObject(nameRecord)
					if err != nil {
						return err
					}
					if err := storeRegistryObject(tx, "registry_names", nameID, nameBytes); err != nil {
						return err
					}
				}
			}
			return storeRegistryObject(tx, "registry_objects", receiptID, receiptBytes)
		})
		if err == nil {
			result = packageResult(pin, revID, changed)
		}
		return err
	})
	return result, err
}

func encodeSavedObject(object any) (string, []byte, error) {
	data, err := marshalObject(object)
	if err != nil {
		return "", nil, err
	}
	return fmt.Sprintf("%x", sha256.Sum256(data)), data, nil
}

func savedSnapshot(pin lockfile.Package) ([]byte, error) {
	lock := lockfile.PackLock{Packages: []lockfile.Package{pin}}
	data, err := lock.Encode()
	if err != nil {
		return nil, err
	}
	normalized, _, err := normalizeTOML(data)
	return normalized, err
}

func normalizedSavedTree(name string, files []cache.TreeFile) (savedTree, error) {
	root, err := os.MkdirTemp("", "ap-library-manifest-")
	if err != nil {
		return savedTree{}, err
	}
	defer os.RemoveAll(root)
	manifest := filepath.Join(root, ".claude-plugin", "plugin.json")
	if err := os.MkdirAll(filepath.Dir(manifest), 0o700); err != nil {
		return savedTree{}, err
	}
	if err := os.WriteFile(manifest, fmt.Appendf(nil, "{\"name\":%q}\n", name), 0o600); err != nil {
		return savedTree{}, err
	}
	if err := cache.NormalizePluginLayout(root); err != nil {
		return savedTree{}, err
	}
	files = slices.Clone(files)
	for _, dir := range []string{".claude-plugin", ".codex-plugin", ".cursor-plugin"} {
		path := dir + "/plugin.json"
		data, err := os.ReadFile(filepath.Join(root, path))
		if err != nil {
			return savedTree{}, err
		}
		files = append(files, cache.TreeFile{Path: path, Data: data})
	}
	slices.SortFunc(files, func(a, b cache.TreeFile) int { return strings.Compare(a.Path, b.Path) })
	tree := savedTree{ObjectType: savedTreeType, Schema: objectSchema, Files: files, ContentHash: cache.TreeFilesDigest(files)}
	if !validSavedTree(tree) {
		return savedTree{}, ErrSavedTooLarge
	}
	return tree, nil
}

func savedOperationKey(in SavePackageInput) string {
	return fmt.Sprintf("%x", sha256.Sum256([]byte(in.Node+"\x00"+in.Source.Checkout+"\x00"+in.Operation)))
}

func (s *Store) ReplaySavedPackage(in SavePackageInput) (SavedPackage, bool, error) {
	prior, err := s.savedOperation(savedOperationKey(in))
	if err != nil || prior.Revision == "" {
		return SavedPackage{}, false, err
	}
	if prior.Request != in.RequestDigest {
		return SavedPackage{}, true, ErrPreviewChanged
	}
	result, err := s.savedResult(prior.Revision, prior.Changed)
	return result, true, err
}

func (s *Store) savedOperation(key string) (savedOperation, error) {
	var id string
	err := s.sql.Reader.QueryRow("SELECT digest FROM registry_objects WHERE json_extract(body,'$.object_type')=? AND json_extract(body,'$.key')=?", savedOperationType, key).Scan(&id)
	if errors.Is(err, sql.ErrNoRows) {
		return savedOperation{}, nil
	}
	if err != nil {
		return savedOperation{}, err
	}
	var receipt savedOperation
	err = s.readObject(id, &receipt)
	return receipt, err
}

func (s *Store) savedResult(revisionID string, changed bool) (SavedPackage, error) {
	rev, err := s.readRevision(revisionID)
	if err != nil {
		return SavedPackage{}, err
	}
	if rev.SavedPackage == nil {
		return SavedPackage{}, ErrSavedInput
	}
	pkg, err := s.readPackage(rev.PackageIDs[0])
	if err != nil {
		return SavedPackage{}, err
	}
	pin := cache.LibraryPackage(rev.AgentpackID, pkg.Commit, pkg.Name, pkg.ContentHash)
	if pkg.Module != pin.Module || pkg.CacheKey != pin.CacheKey || pkg.URL != pin.URL {
		return SavedPackage{}, ErrSavedInput
	}
	return packageResult(pin, rev.ID, changed), nil
}

func packageResult(pkg lockfile.Package, revision string, changed bool) SavedPackage {
	return SavedPackage{ID: pkg.Repo, Module: pkg.Module, Name: pkg.Name, Revision: revision, Commit: pkg.Commit, CacheKey: pkg.CacheKey, ContentHash: pkg.ContentHash, Spec: pkg.Module + "@" + pkg.Commit, Changed: changed}
}

func (s *Store) SavedHeads() ([]SavedPackage, error) {
	idx, err := s.readIndex()
	if err != nil {
		return nil, err
	}
	out := []SavedPackage{}
	for _, pack := range idx.Agentpacks {
		if !pack.saved || len(pack.Heads) != 1 {
			continue
		}
		result, err := s.savedResult(pack.Heads[0], false)
		if errors.Is(err, os.ErrNotExist) {
			continue
		}
		if err != nil {
			return nil, err
		}
		out = append(out, result)
	}
	slices.SortFunc(out, func(a, b SavedPackage) int { return strings.Compare(a.Name+"/"+a.ID, b.Name+"/"+b.ID) })
	return out, nil
}

func (s *Store) SavedSource(revision string) (Revision, error) { return s.readRevision(revision) }

func (s *Store) LookupSavedPackage(id, commit string, live bool) (lockfile.Package, error) {
	if _, ok := cache.LibraryID(cache.LibraryModulePrefix + id); !ok || (commit != "" && !cache.IsLibraryCommit(commit)) {
		return lockfile.Package{}, ErrSavedInput
	}
	if live || commit == "" {
		deleted, err := s.AgentpackDeleted(id)
		if err != nil {
			return lockfile.Package{}, err
		}
		if deleted {
			return lockfile.Package{}, ErrSavedRemoved
		}
	}
	if commit == "" {
		idx, err := s.readIndex()
		if err != nil {
			return lockfile.Package{}, err
		}
		pack := idx.Agentpacks[id]
		if !pack.saved || len(pack.Heads) != 1 {
			return lockfile.Package{}, ErrSavedUnavailable
		}
		result, err := s.savedResult(pack.Heads[0], false)
		if errors.Is(err, os.ErrNotExist) {
			err = ErrSavedUnavailable
		}
		if err != nil {
			return lockfile.Package{}, err
		}
		return cache.LibraryPackage(id, result.Commit, result.Name, result.ContentHash), nil
	}
	var packageID string
	err := s.sql.Reader.QueryRow(`SELECT p.digest FROM registry_objects r,
 json_each(r.body,'$.package_ids') AS refs JOIN registry_objects p ON p.digest=refs.value
 WHERE json_extract(r.body,'$.agentpack_id')=? AND json_type(r.body,'$.saved_package')='object'
 AND json_extract(p.body,'$.module')=? AND json_extract(p.body,'$.commit')=? AND json_extract(p.body,'$.url')=?
 ORDER BY p.digest LIMIT 1`, id, cache.LibraryModulePrefix+id, commit, cache.LibraryURLPrefix+id+"@"+commit).Scan(&packageID)
	if errors.Is(err, sql.ErrNoRows) {
		return lockfile.Package{}, ErrSavedUnavailable
	}
	if err != nil {
		return lockfile.Package{}, err
	}
	pkg, err := s.readPackage(packageID)
	if err != nil {
		return lockfile.Package{}, err
	}
	pin := cache.LibraryPackage(id, pkg.Commit, pkg.Name, pkg.ContentHash)
	if pin.CacheKey != pkg.CacheKey || pin.Owner != pkg.Owner || pin.Repo != pkg.Repo || string(pin.Kind) != pkg.Kind || pkg.Path != "" {
		return lockfile.Package{}, ErrSavedInput
	}
	return pin, nil
}

func (s *Store) FillSavedPackage(pin lockfile.Package, destination string) error {
	pkg, err := s.LookupSavedPackage(pin.Repo, pin.Commit, false)
	if err != nil {
		return err
	}
	pkg.Direct = pin.Direct
	if pkg.ContentHash != pin.ContentHash {
		return &cache.IntegrityError{Package: pin, Expected: pin.ContentHash, Actual: pkg.ContentHash, Fetched: true}
	}
	if pkg != pin {
		return ErrSavedIntegrity
	}
	var tree savedTree
	if err := s.readObject(pkg.Commit, &tree); errors.Is(err, os.ErrNotExist) {
		return ErrSavedUnavailable
	} else if err != nil {
		return ErrSavedIntegrity
	}
	if tree.ObjectType != savedTreeType || !validSavedTree(tree) || tree.ContentHash != pkg.ContentHash {
		return ErrSavedIntegrity
	}
	root, err := os.OpenRoot(destination)
	if err != nil {
		return err
	}
	defer root.Close()
	for _, file := range tree.Files {
		name := filepath.FromSlash(file.Path)
		if err := root.MkdirAll(filepath.Dir(name), 0o755); err != nil {
			return err
		}
		mode := os.FileMode(0o644)
		if file.Executable {
			mode = 0o755
		}
		out, err := root.OpenFile(name, os.O_WRONLY|os.O_CREATE|os.O_EXCL, mode)
		if err != nil {
			return err
		}
		_, writeErr := out.Write(file.Data)
		if err := errors.Join(writeErr, out.Close(), paths.PackageFileMode(filepath.Join(destination, name), mode)); err != nil {
			return err
		}
	}
	return nil
}

func (s *Store) SavedPackageByCacheKey(key, digest string) (lockfile.Package, error) {
	var id, commit string
	err := s.sql.Reader.QueryRow("SELECT json_extract(body,'$.repo'),json_extract(body,'$.commit') FROM registry_objects WHERE json_extract(body,'$.cache_key')=? AND json_extract(body,'$.content_hash')=? AND json_extract(body,'$.url') LIKE 'agentpack-library:%' LIMIT 1", key, digest).Scan(&id, &commit)
	if errors.Is(err, sql.ErrNoRows) {
		return lockfile.Package{}, ErrSavedUnavailable
	}
	if err != nil {
		return lockfile.Package{}, err
	}
	pkg, err := s.LookupSavedPackage(id, commit, false)
	if err == nil && (pkg.ContentHash != digest || pkg.CacheKey != key) {
		return lockfile.Package{}, ErrSavedInput
	}
	return pkg, err
}
