// Package registry stores immutable, content-addressed package records and
// agentpack revisions under the user's agentpack home.
package registry

import (
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"sort"
	"strings"
	"sync"
	"sync/atomic"
	"time"

	"github.com/olegpustovit/agentpack/internal/lockfile"
	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/state"
	"github.com/olegpustovit/agentpack/internal/vaultfence"
)

const (
	objectsDir      = "objects"
	bindingsDir     = "bindings"
	metadataDir     = "metadata"
	capturesDir     = "captures"
	transactionsDir = "transactions"
	peersDir        = "peers"
	draftsDir       = "drafts"
	tombstonesDir   = "tombstones"
	indexName       = "index.json"
	objectSchema    = 1
)

var ErrNotFound = errors.New("registry item not found")
var ErrPreviewChanged = errors.New("the project changed. Review the change again")

type Store struct {
	root           string
	sql            *state.Store
	ownsSQL        bool
	vaultAuthority atomic.Pointer[vaultfence.Client]
	// memo holds one validated object per kind and digest, stamped with its conflict position.
	memo       sync.Map
	stamps     stampCache
	indexCache indexCache
}

// New opens the Library in state.db and its local capture/restore files under registry/.
func New(home string) (*Store, error) {
	if strings.TrimSpace(home) == "" {
		return nil, fmt.Errorf("agentpack home is required")
	}
	db, err := state.Open(home)
	if err != nil {
		return nil, err
	}
	s, err := NewWithStore(db, filepath.Join(home, "registry"))
	if err != nil {
		return nil, errors.Join(err, db.Close())
	}
	s.ownsSQL = true
	return s, nil
}

// NewWithStore opens the Library using a caller-owned state store.
func NewWithStore(db *state.Store, root string) (*Store, error) {
	root, err := filepath.Abs(root)
	if err != nil {
		return nil, err
	}
	if err := os.MkdirAll(root, 0o700); err != nil {
		return nil, fmt.Errorf("create registry: %w", err)
	}
	if info, err := os.Lstat(root); err != nil || !info.IsDir() || info.Mode()&os.ModeSymlink != 0 {
		return nil, fmt.Errorf("registry root must be a real directory")
	}
	if err := os.Chmod(root, 0700); err != nil {
		return nil, err
	}
	for _, name := range []string{capturesDir, transactionsDir} {
		path := filepath.Join(root, name)
		if err := os.MkdirAll(path, 0700); err != nil {
			return nil, err
		}
		if info, err := os.Lstat(path); err != nil || !info.IsDir() || info.Mode()&os.ModeSymlink != 0 {
			return nil, fmt.Errorf("registry storage directory is invalid")
		}
	}
	return &Store{root: root, sql: db}, nil
}

func (s *Store) StateStore() *state.Store { return s.sql }

func (s *Store) Close() error {
	if s.ownsSQL {
		return s.sql.Close()
	}
	return nil
}

type Package struct {
	ID          string `json:"id"`
	Schema      int    `json:"schema,omitempty"`
	Module      string `json:"module"`
	Direct      bool   `json:"direct,omitempty"`
	Commit      string `json:"commit"`
	ContentHash string `json:"content_hash,omitempty"`
	Kind        string `json:"kind"`
	URL         string `json:"url"`
	Owner       string `json:"owner"`
	Repo        string `json:"repo"`
	Path        string `json:"path,omitempty"`
	CacheKey    string `json:"cache_key"`
	Name        string `json:"name,omitempty"`
	SourceNode  string `json:"source_node,omitempty"`
	Project     string `json:"project,omitempty"`
}

type Revision struct {
	SavedPackage            *SavedPackageSource `json:"saved_package,omitempty"`
	ID                      string              `json:"id"`
	Schema                  int                 `json:"schema,omitempty"`
	AgentpackID             string              `json:"agentpack_id"`
	ParentIDs               []string            `json:"parent_ids,omitempty"`
	Manifest                string              `json:"manifest"`
	Lock                    string              `json:"lock"`
	PackageIDs              []string            `json:"package_ids,omitempty"`
	SourceNode              string              `json:"source_node,omitempty"`
	Project                 string              `json:"project,omitempty"`
	CreatedAt               time.Time           `json:"created_at"`
	Label                   string              `json:"label,omitempty"`
	Mode                    string              `json:"mode,omitempty"`
	NeedsLocalConfiguration bool                `json:"needs_local_configuration,omitempty"`
}

type Agentpack struct {
	saved     bool
	ID        string   `json:"id"`
	Name      string   `json:"name"`
	Revisions []string `json:"revisions"`
	Heads     []string `json:"heads"`
}

type CaptureInput struct {
	ID         string
	Name       string
	Label      string
	Mode       string
	SourceNode string
	Project    string
	Manifest   []byte
	Lock       []byte
	CreatedAt  time.Time
	ParentIDs  []string
	// Independent starts a new branch of history when a local project gains an origin.
	Independent bool
}

type DiffResult struct {
	Add           []string `json:"add"`
	Update        []string `json:"update"`
	Remove        []string `json:"remove"`
	Mode          string   `json:"mode"`
	PreviewDigest string   `json:"preview_digest,omitempty"`
}

type bindings struct {
	Values map[string]string `json:"values"`
}

// Capture appends a content-addressed revision, creating a stable agentpack ID when absent.
func (s *Store) Capture(input CaptureInput) (Agentpack, Revision, error) {
	var pack Agentpack
	var revision Revision
	err := s.withLock(func() error {
		var err error
		pack, revision, err = s.captureUnlocked(input)
		return err
	})
	return pack, revision, err
}

func (s *Store) captureUnlocked(input CaptureInput) (Agentpack, Revision, error) {
	var pack Agentpack
	var revision Revision
	if strings.TrimSpace(input.Project) == "" {
		return pack, revision, fmt.Errorf("project is required")
	}
	if input.CreatedAt.IsZero() {
		input.CreatedAt = time.Now().UTC()
	}
	cleanManifest, manifestBindings, err := normalizeTOML(input.Manifest)
	if err != nil {
		return pack, revision, fmt.Errorf("normalize agentpack.toml: %w", safeParseError{cause: err})
	}
	cleanLock, lockBindings, err := normalizeTOML(input.Lock)
	if err != nil {
		return pack, revision, fmt.Errorf("normalize pack.lock: %w", safeParseError{cause: err})
	}
	lockValue, err := validateSnapshot(cleanManifest, cleanLock)
	if err != nil {
		return pack, revision, err
	}

	idx, err := s.readIndex()
	if err != nil {
		return pack, revision, err
	}
	if input.ID == "" {
		input.ID, err = randomID()
		if err != nil {
			return pack, revision, err
		}
	}
	if !validID(input.ID) {
		return pack, revision, fmt.Errorf("invalid agentpack id")
	}
	if _, deleted, err := s.tombstoneFor(input.ID); err != nil {
		return pack, revision, err
	} else if deleted {
		return pack, revision, fmt.Errorf("agentpack was deleted and cannot be captured")
	}
	pack, exists := idx.Agentpacks[input.ID]
	if pack.saved {
		return pack, revision, ErrNotFound
	}
	if !exists {
		pack = Agentpack{ID: input.ID, Name: strings.TrimSpace(input.Name)}
		if pack.Name == "" {
			pack.Name = filepath.Base(input.Project)
		}
		if pack.Name == "" || pack.Name == "." {
			pack.Name = "agentpack"
		}
		if obs.CredentialShaped(pack.Name) {
			return pack, revision, fmt.Errorf("agentpack name contains credential-shaped data")
		}
		pack.Revisions = []string{}
	}
	if !input.Independent && len(input.ParentIDs) == 0 && len(pack.Revisions) > 0 {
		if len(pack.Heads) > 1 {
			if err := s.mergeHeadsUnlocked(input.ID); err != nil {
				return pack, revision, err
			}
			if idx, err = s.readIndex(); err != nil {
				return pack, revision, err
			}
			pack = idx.Agentpacks[input.ID]
		}
		switch len(pack.Heads) {
		case 0:
			input.ParentIDs = []string{pack.Revisions[len(pack.Revisions)-1]}
		case 1:
			input.ParentIDs = []string{pack.Heads[0]}
		default:
			parent, err := s.captureParent(pack.Heads, redactMetadata(input.SourceNode), redactMetadata(input.Project))
			if err != nil {
				return pack, revision, err
			}
			input.ParentIDs = []string{parent}
		}
	}
	for _, parent := range input.ParentIDs {
		parentRevision, err := s.readRevision(parent)
		if err != nil {
			return pack, revision, fmt.Errorf("read parent revision: %w", err)
		}
		if parentRevision.AgentpackID != input.ID {
			return pack, revision, fmt.Errorf("parent revision belongs to another agentpack")
		}
	}
	if len(pack.Revisions) > 0 {
		for _, head := range pack.Heads {
			latest, err := s.readRevision(head)
			if err != nil {
				return pack, revision, err
			}
			if sameTOML([]byte(latest.Manifest), cleanManifest) && sameTOML([]byte(latest.Lock), cleanLock) && latest.Mode == input.Mode {
				allBindings := bindings{Values: mergeBindings(manifestBindings, lockBindings, "manifest:", "lock:")}
				if len(allBindings.Values) > 0 {
					if err := s.writeBindings(latest.ID, allBindings); err != nil {
						return pack, revision, err
					}
				}
				return pack, latest, nil
			}
		}
	}
	packageIDs := make([]string, 0, len(lockValue.Packages))
	for _, p := range lockValue.Packages {
		item := Package{Schema: objectSchema, Module: p.Module, Direct: p.Direct, Commit: p.Commit, ContentHash: p.ContentHash, Kind: string(p.Kind), URL: p.URL, Owner: p.Owner, Repo: p.Repo, Path: p.Path, CacheKey: p.CacheKey, Name: p.Name, SourceNode: redactMetadata(input.SourceNode), Project: redactMetadata(input.Project)}
		id, err := s.writeObject(item)
		if err != nil {
			return pack, revision, err
		}
		packageIDs = append(packageIDs, id)
	}
	sort.Strings(packageIDs)
	revision = Revision{Schema: objectSchema, AgentpackID: input.ID, ParentIDs: sorted(input.ParentIDs), Manifest: string(cleanManifest), Lock: string(cleanLock), PackageIDs: packageIDs, SourceNode: redactMetadata(input.SourceNode), Project: redactMetadata(input.Project), CreatedAt: input.CreatedAt.UTC(), Label: redactMetadata(input.Label), Mode: input.Mode, NeedsLocalConfiguration: len(manifestBindings)+len(lockBindings) > 0}
	revision.ID, err = s.writeObject(revision)
	if err != nil {
		return pack, revision, err
	}
	// Persist local values only after public object IDs are known. They never enter object content or its digest.
	allBindings := bindings{Values: mergeBindings(manifestBindings, lockBindings, "manifest:", "lock:")}
	if len(allBindings.Values) > 0 {
		if err := s.writeBindings(revision.ID, allBindings); err != nil {
			return pack, revision, err
		}
	}
	if !exists {
		if _, err := s.writeName(input.ID, pack.Name, input.SourceNode, input.CreatedAt); err != nil {
			return pack, revision, err
		}
	}
	pack.Revisions = append(pack.Revisions, revision.ID)
	pack.Heads, err = s.revisionHeads(pack.Revisions)
	if err != nil {
		return pack, revision, err
	}
	if err := s.writeMetadata(pack); err != nil {
		return pack, revision, err
	}
	return pack, revision, nil
}

// ListAgentpacks returns named packs from the rebuildable index.
func (s *Store) ListAgentpacks() ([]Agentpack, error) {
	idx, err := s.readIndex()
	if err != nil {
		return nil, err
	}
	out := make([]Agentpack, 0, len(idx.Agentpacks))
	for _, p := range idx.Agentpacks {
		if !p.saved {
			out = append(out, p)
		}
	}
	sort.Slice(out, func(i, j int) bool { return out[i].Name < out[j].Name })
	return out, nil
}

// AgentpackDeleted reports whether a stable agentpack ID has a local tombstone.
func (s *Store) AgentpackDeleted(id string) (bool, error) {
	if !validID(id) {
		return false, fmt.Errorf("invalid agentpack id")
	}
	_, deleted, err := s.tombstoneFor(id)
	return deleted, err
}

// ListPackages loads and verifies every indexed package object.
func (s *Store) ListPackages() ([]Package, error) {
	idx, err := s.readIndex()
	if err != nil {
		return nil, err
	}
	out := make([]Package, 0, len(idx.Packages))
	for _, id := range idx.Packages {
		p, err := s.readPackage(id)
		if err != nil {
			return nil, err
		}
		out = append(out, p)
	}
	sort.Slice(out, func(i, j int) bool {
		if out[i].Module == out[j].Module {
			return out[i].Commit < out[j].Commit
		}
		return out[i].Module < out[j].Module
	})
	return out, nil
}

// ImportPackages adds indexed cache package records to the Library without
// associating it with a synthetic agentpack revision.
func (s *Store) ImportPackages(packages []Package) error {
	for i := range packages {
		p := &packages[i]
		if strings.TrimSpace(p.Module) == "" || obs.CredentialShaped(p.Module) || strings.TrimSpace(p.Commit) == "" || !validCacheKey(p.CacheKey) ||
			(p.Kind != string(lockfile.PackageSkill) && p.Kind != string(lockfile.PackagePlugin)) ||
			(p.ContentHash != "" && !lockfile.ValidContentHash(p.ContentHash)) {
			return fmt.Errorf("invalid package registry record")
		}
		p.Schema = objectSchema
		p.ID = ""
		p.URL = redactMetadata(p.URL)
		p.Name = redactMetadata(p.Name)
		p.Owner = redactMetadata(p.Owner)
		p.Repo = redactMetadata(p.Repo)
		p.Path = redactMetadata(p.Path)
	}
	return s.withLock(func() error {
		idx, err := s.readIndex()
		if err != nil {
			return err
		}
		pins := map[string]bool{}
		for _, id := range idx.Packages {
			existing, err := s.readPackage(id)
			if err != nil {
				return err
			}
			pins[packagePinKey(existing)] = true
			pins[packagePinWithoutHash(existing)] = true
		}
		for _, p := range packages {
			if pins[packagePinKey(p)] || p.ContentHash == "" && pins[packagePinWithoutHash(p)] {
				continue
			}
			if _, err := s.writeObject(p); err != nil {
				return err
			}
			pins[packagePinKey(p)] = true
			pins[packagePinWithoutHash(p)] = true
		}
		return nil
	})
}

func packagePinKey(p Package) string {
	return strings.Join([]string{p.Module, p.Commit, p.CacheKey, p.ContentHash}, "\x00")
}

func packagePinWithoutHash(p Package) string {
	return strings.Join([]string{p.Module, p.Commit, p.CacheKey}, "\x00")
}

func (s *Store) Get(id string) (Agentpack, []Revision, error) {
	idx, err := s.readIndex()
	if err != nil {
		return Agentpack{}, nil, err
	}
	p, ok := idx.Agentpacks[id]
	if !ok || p.saved {
		return Agentpack{}, nil, ErrNotFound
	}
	revisions := make([]Revision, 0, len(p.Revisions))
	for _, rid := range p.Revisions {
		r, err := s.readRevision(rid)
		if err != nil {
			return p, nil, err
		}
		revisions = append(revisions, r)
	}
	return p, revisions, nil
}

func (s *Store) Rename(id, name string) (Agentpack, error) {
	name = strings.TrimSpace(name)
	if name == "" || obs.CredentialShaped(name) {
		return Agentpack{}, fmt.Errorf("invalid agentpack name")
	}
	var result Agentpack
	err := s.withLock(func() error {
		idx, err := s.readIndex()
		if err != nil {
			return err
		}
		p, ok := idx.Agentpacks[id]
		if !ok || p.saved {
			return ErrNotFound
		}
		if p.Name == name {
			result = p
			return nil
		}
		node, _ := os.Hostname()
		if _, err := s.writeName(id, name, node, time.Now().UTC()); err != nil {
			return err
		}
		p.Name = name
		if err := s.writeMetadata(p); err != nil {
			return err
		}
		result = p
		return nil
	})
	return result, err
}

// Diff compares package pins and selected mode from two verified revisions.
func (s *Store) Diff(fromID, toID string) (DiffResult, error) {
	from, err := s.readRevision(fromID)
	if err != nil {
		return DiffResult{}, err
	}
	to, err := s.readRevision(toID)
	if err != nil {
		return DiffResult{}, err
	}
	a, err := s.revisionPackages(from)
	if err != nil {
		return DiffResult{}, err
	}
	b, err := s.revisionPackages(to)
	if err != nil {
		return DiffResult{}, err
	}
	result := DiffResult{Add: []string{}, Update: []string{}, Remove: []string{}, Mode: to.Mode}
	for module, p := range b {
		old, ok := a[module]
		if !ok {
			result.Add = append(result.Add, module)
		} else if packagePinChanged(old, p) {
			result.Update = append(result.Update, module)
		}
	}
	for module := range a {
		if _, ok := b[module]; !ok {
			result.Remove = append(result.Remove, module)
		}
	}
	sort.Strings(result.Add)
	sort.Strings(result.Update)
	sort.Strings(result.Remove)
	return result, nil
}

func packagePinChanged(a, b Package) bool {
	return a.Module != b.Module || a.Direct != b.Direct || a.Commit != b.Commit || a.ContentHash != b.ContentHash || a.Kind != b.Kind || a.URL != b.URL || a.Owner != b.Owner || a.Repo != b.Repo || a.Path != b.Path || a.CacheKey != b.CacheKey || a.Name != b.Name
}

// Preview exposes the redacted target snapshot; bindings are private to this machine.
func (s *Store) Preview(id, revisionID, directory string) (Revision, DiffResult, error) {
	_, revs, err := s.Get(id)
	if err != nil {
		return Revision{}, DiffResult{}, err
	}
	var target *Revision
	for i := range revs {
		if revs[i].ID == revisionID {
			target = &revs[i]
			break
		}
	}
	if target == nil {
		return Revision{}, DiffResult{}, ErrNotFound
	}
	diff := DiffResult{Add: []string{}, Update: []string{}, Remove: []string{}, Mode: target.Mode}
	current, err := readReviewSnapshot(directory)
	if err != nil {
		return Revision{}, DiffResult{}, err
	}
	if current.hadManifest && current.hadLock {
		currentLock, e := decodeLock(current.lock)
		if e != nil {
			return Revision{}, DiffResult{}, e
		}
		targetLock, e := decodeLock([]byte(target.Lock))
		if e != nil {
			return Revision{}, DiffResult{}, e
		}
		diff = diffLocks(currentLock, targetLock, target.Mode)
	} else {
		targetLock, e := decodeLock([]byte(target.Lock))
		if e != nil {
			return Revision{}, DiffResult{}, e
		}
		diff = diffLocks(lockfile.PackLock{}, targetLock, target.Mode)
	}
	diff.PreviewDigest = current.digest(directory, "restore:"+id+":"+revisionID)
	return *target, diff, nil
}
