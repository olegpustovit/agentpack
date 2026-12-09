package registry

import (
	"bytes"
	"crypto/sha256"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"sort"

	"github.com/olegpustovit/agentpack/internal/lockfile"
	"github.com/olegpustovit/agentpack/internal/paths"
)

// Restore writes the selected definition, runs apply, and restores both original files on any failure.
func (s *Store) Restore(id, revisionID, directory, previewDigest string, apply func() error) error {
	return s.restore(id, revisionID, directory, previewDigest, nil, nil, apply, nil)
}

// RestorePackEject keeps the Git index snapshot in the working-file journal.
func (s *Store) RestorePackEject(id, revisionID, directory, previewDigest string, eject PackEject, overlay func([]byte) ([]byte, error), apply, rollbackIndex func() error) error {
	return s.restore(id, revisionID, directory, previewDigest, &eject, overlay, apply, rollbackIndex)
}

func (s *Store) restore(id, revisionID, directory, previewDigest string, eject *PackEject, overlay func([]byte) ([]byte, error), apply, rollbackIndex func() error) error {
	if err := s.Recover(directory); err != nil {
		return err
	}
	_, revs, err := s.Get(id)
	if err != nil {
		return err
	}
	var target *Revision
	for i := range revs {
		if revs[i].ID == revisionID {
			target = &revs[i]
			break
		}
	}
	if target == nil {
		return ErrNotFound
	}
	if eject != nil && target.NeedsLocalConfiguration {
		return fmt.Errorf("pack needs local configuration")
	}
	manifestData, lockData, err := s.restoreBytes(*target)
	if err != nil {
		return err
	}
	if overlay != nil {
		manifestData, err = overlay(manifestData)
		if err != nil {
			return err
		}
	}
	root, err := canonicalDirectory(directory)
	if err != nil {
		return err
	}
	info, err := os.Lstat(root)
	if err != nil {
		return err
	}
	if !info.IsDir() || info.Mode()&os.ModeSymlink != 0 {
		return fmt.Errorf("restore destination must be a real directory")
	}
	manifestPath, lockPath := paths.ManifestPath(root), paths.LockPath(root)
	oldManifest, hadManifest, oldManifestMode, err := readRegularOptional(manifestPath)
	if err != nil {
		return err
	}
	oldLock, hadLock, oldLockMode, err := readRegularOptional(lockPath)
	if err != nil {
		return err
	}
	if previewDigest != "" {
		old := reviewSnapshot{oldManifest, oldLock, hadManifest, hadLock}
		if old.digest(directory, "restore:"+id+":"+revisionID) != previewDigest {
			return ErrPreviewChanged
		}
	}
	transactionPath, err := s.journalPath(root)
	if err != nil {
		return err
	}
	if _, err := os.Lstat(transactionPath); !os.IsNotExist(err) {
		if err != nil {
			return err
		}
		return ErrPreviewChanged
	}
	journal := restoreJournal{PackEject: eject, Project: root, Manifest: oldManifest, Lock: oldLock, HadManifest: hadManifest, HadLock: hadLock, ManifestMode: oldManifestMode, LockMode: oldLockMode}
	if eject != nil {
		journal.EjectManifest, journal.EjectLock = manifestData, lockData
	}
	transactionPath, err = s.writeJournal(root, journal)
	if err != nil {
		return err
	}
	manifestMode, lockMode := oldManifestMode, oldLockMode
	if !hadManifest {
		manifestMode = 0o644
	}
	if !hadLock {
		lockMode = 0o644
	}
	rollback := func() error {
		var errs []error
		if err := restoreOne(manifestPath, oldManifest, hadManifest, oldManifestMode); err != nil {
			errs = append(errs, err)
		}
		if err := restoreOne(lockPath, oldLock, hadLock, oldLockMode); err != nil {
			errs = append(errs, err)
		}
		if rollbackIndex != nil {
			errs = append(errs, rollbackIndex())
		}
		joined := errors.Join(errs...)
		if joined == nil {
			joined = removeDurable(transactionPath)
		}
		return joined
	}
	if err := writeAtomic(manifestPath, manifestData, manifestMode); err != nil {
		return errors.Join(err, rollback())
	}
	if err := writeAtomic(lockPath, lockData, lockMode); err != nil {
		return errors.Join(err, rollback())
	}
	if apply != nil {
		if err := apply(); err != nil {
			return errors.Join(err, rollback())
		}
	}
	if err := removeDurable(transactionPath); err != nil {
		return fmt.Errorf("finish registry restore transaction: %w", err)
	}
	return nil
}

type reviewSnapshot struct {
	manifest, lock       []byte
	hadManifest, hadLock bool
}

func readReviewSnapshot(directory string) (reviewSnapshot, error) {
	manifest, hadManifest, _, err := readRegularOptional(paths.ManifestPath(directory))
	if err != nil {
		return reviewSnapshot{}, err
	}
	lock, hadLock, _, err := readRegularOptional(paths.LockPath(directory))
	return reviewSnapshot{manifest, lock, hadManifest, hadLock}, err
}

func (s reviewSnapshot) digest(directory, action string) string {
	input := fmt.Sprintf("%q:%q:%t:%x:%t:%x", directory, action, s.hadManifest, sha256.Sum256(s.manifest), s.hadLock, sha256.Sum256(s.lock))
	return fmt.Sprintf("%x", sha256.Sum256([]byte(input)))
}

// PackDigest covers both files and binds a preview to the action and current head.
func PackDigest(directory, action string) (string, error) {
	current, err := readReviewSnapshot(directory)
	if err != nil {
		return "", err
	}
	return current.digest(directory, action), nil
}

// ComparePack compares the checkout to the redacted snapshot and counts package changes.
func ComparePack(directory string, revision Revision) (bool, DiffResult, error) {
	current, err := readReviewSnapshot(directory)
	if err != nil {
		return false, DiffResult{}, err
	}
	manifest, _, err := normalizeTOML(current.manifest)
	if err != nil {
		return false, DiffResult{}, err
	}
	lock := lockfile.PackLock{}
	if current.hadLock {
		lock, err = lockfile.Parse(current.lock)
		if err != nil {
			return false, DiffResult{}, err
		}
	}
	target, err := lockfile.Parse([]byte(revision.Lock))
	if err != nil {
		return false, DiffResult{}, err
	}
	diff := diffLocks(target, lock, revision.Mode)
	same := current.hadManifest && current.hadLock && sameTOML(manifest, []byte(revision.Manifest)) && len(diff.Add)+len(diff.Update)+len(diff.Remove) == 0
	return same, diff, nil
}

func CheckInstallPreview(directory, spec, expected string) error {
	if expected == "" {
		return nil
	}
	current, err := readReviewSnapshot(directory)
	if err != nil {
		return err
	}
	if current.digest(directory, "install:"+spec) != expected {
		return ErrPreviewChanged
	}
	return nil
}

func captureProject(directory string) (CaptureInput, error) {
	manifestData, err := readRequired(paths.ManifestPath(directory))
	if err != nil {
		return CaptureInput{}, err
	}
	lockData, err := readRequired(paths.LockPath(directory))
	if err != nil {
		return CaptureInput{}, err
	}
	return CaptureInput{Project: directory, Manifest: manifestData, Lock: lockData}, nil
}

func diffLocks(a, b lockfile.PackLock, modeName string) DiffResult {
	am := map[string]lockfile.Package{}
	bm := map[string]lockfile.Package{}
	for _, p := range a.Packages {
		am[p.Module] = p
	}
	for _, p := range b.Packages {
		bm[p.Module] = p
	}
	r := DiffResult{Add: []string{}, Update: []string{}, Remove: []string{}, Mode: modeName}
	for m, pkg := range bm {
		old, ok := am[m]
		if !ok {
			r.Add = append(r.Add, m)
		} else if old != pkg {
			r.Update = append(r.Update, m)
		}
	}
	for m := range am {
		if _, ok := bm[m]; !ok {
			r.Remove = append(r.Remove, m)
		}
	}
	sort.Strings(r.Add)
	sort.Strings(r.Update)
	sort.Strings(r.Remove)
	return r
}

func (s *Store) restoreBytes(revision Revision) ([]byte, []byte, error) {
	var b bindings
	data, exists, err := s.readBindings(revision.ID)
	if err != nil {
		return nil, nil, err
	}
	if exists {
		if err := json.Unmarshal(data, &b); err != nil {
			return nil, nil, fmt.Errorf("parse local registry bindings")
		}
	}
	if b.Values == nil {
		b.Values = map[string]string{}
	}
	manifestData := []byte(revision.Manifest)
	lockData := []byte(revision.Lock)
	_, manifestSecrets, err := normalizeTOML(manifestData)
	if err != nil {
		return nil, nil, fmt.Errorf("validate redacted revision manifest")
	}
	_, lockSecrets, err := normalizeTOML(lockData)
	if err != nil {
		return nil, nil, fmt.Errorf("validate redacted revision lock")
	}
	expected := mergeBindings(manifestSecrets, lockSecrets, "manifest:", "lock:")
	if revision.NeedsLocalConfiguration != (len(expected) != 0) || len(expected) != len(b.Values) {
		return nil, nil, fmt.Errorf("revision needs local configuration on this machine")
	}
	for path := range expected {
		if _, ok := b.Values[path]; !ok {
			return nil, nil, fmt.Errorf("revision needs local configuration on this machine")
		}
	}
	for path := range b.Values {
		if _, ok := expected[path]; !ok {
			return nil, nil, fmt.Errorf("local registry binding does not match revision")
		}
	}
	if revision.NeedsLocalConfiguration && len(b.Values) == 0 {
		return nil, nil, fmt.Errorf("revision needs local configuration on this machine")
	}
	manifestData, err = applyBindings(manifestData, b.Values, "manifest:")
	if err != nil {
		return nil, nil, fmt.Errorf("restore local manifest bindings: %w", err)
	}
	lockData, err = applyBindings(lockData, b.Values, "lock:")
	if err != nil {
		return nil, nil, fmt.Errorf("restore local lock bindings: %w", err)
	}
	cleanManifest, _, err := normalizeTOML(manifestData)
	if err != nil || !sameTOML(cleanManifest, []byte(revision.Manifest)) {
		return nil, nil, fmt.Errorf("restored manifest does not match revision")
	}
	cleanLock, _, err := normalizeTOML(lockData)
	if err != nil || !sameTOML(cleanLock, []byte(revision.Lock)) {
		return nil, nil, fmt.Errorf("restored lock does not match revision")
	}
	return manifestData, lockData, nil
}

type optionalFile struct {
	data   []byte
	exists bool
}

type restoreJournal struct {
	ArtifactOperation string      `json:"artifact_operation,omitempty"`
	PackEject         *PackEject  `json:"pack_eject,omitempty"`
	EjectManifest     []byte      `json:"eject_manifest,omitempty"`
	EjectLock         []byte      `json:"eject_lock,omitempty"`
	PackFold          *PackFold   `json:"pack_fold,omitempty"`
	Project           string      `json:"project"`
	Manifest          []byte      `json:"manifest"`
	Lock              []byte      `json:"lock"`
	HadManifest       bool        `json:"had_manifest"`
	HadLock           bool        `json:"had_lock"`
	ManifestMode      os.FileMode `json:"manifest_mode"`
	LockMode          os.FileMode `json:"lock_mode"`
}

func (s *Store) journalPath(project string) (string, error) {
	hash, err := paths.ProjectPathHash(project)
	if err != nil {
		return "", err
	}
	return filepath.Join(s.root, transactionsDir, hash+".json"), nil
}

func (s *Store) writeJournal(project string, journal restoreJournal) (string, error) {
	path, err := s.journalPath(project)
	if err != nil {
		return "", err
	}
	data, err := json.Marshal(journal)
	if err != nil {
		return "", err
	}
	if err := writeAtomic(path, data, 0o600); err != nil {
		return "", err
	}
	return path, nil
}

func validateJournal(data []byte, journal restoreJournal, project string) error {
	var fields map[string]json.RawMessage
	if err := json.Unmarshal(data, &fields); err != nil {
		return fmt.Errorf("parse interrupted restore journal")
	}
	for _, field := range []string{"project", "manifest", "lock", "had_manifest", "had_lock", "manifest_mode", "lock_mode"} {
		if _, ok := fields[field]; !ok {
			return fmt.Errorf("incomplete interrupted restore journal")
		}
	}
	root, err := canonicalDirectory(journal.Project)
	if err != nil || root != project {
		return fmt.Errorf("interrupted restore journal project mismatch")
	}
	if journal.HadManifest && journal.Manifest == nil || journal.HadLock && journal.Lock == nil {
		return fmt.Errorf("incomplete interrupted restore journal")
	}
	if !journal.HadManifest && (len(journal.Manifest) != 0 || journal.ManifestMode != 0) || !journal.HadLock && (len(journal.Lock) != 0 || journal.LockMode != 0) {
		return fmt.Errorf("invalid interrupted restore journal")
	}
	if journal.ManifestMode&^0o777 != 0 || journal.LockMode&^0o777 != 0 {
		return fmt.Errorf("invalid interrupted restore journal modes")
	}
	return nil
}

// Recover rolls back an interrupted restore for one definition directory.
func (s *Store) Recover(directory string) error {
	root, err := canonicalDirectory(directory)
	if err != nil {
		return err
	}
	hash, err := paths.ProjectPathHash(root)
	if err != nil {
		return err
	}
	path := filepath.Join(s.root, transactionsDir, hash+".json")
	data, err := readRegular(path)
	if os.IsNotExist(err) {
		return nil
	}
	if err != nil {
		return err
	}
	var journal restoreJournal
	if err := json.Unmarshal(data, &journal); err != nil {
		return fmt.Errorf("parse interrupted restore journal")
	}
	if journal.ArtifactOperation != "" {
		return ErrArtifactMovePending
	}
	if err := validateJournal(data, journal, root); err != nil {
		return err
	}
	info, err := os.Lstat(root)
	if err != nil {
		return err
	}
	if !info.IsDir() || info.Mode()&os.ModeSymlink != 0 {
		return fmt.Errorf("restore destination must be a real directory")
	}
	if journal.PackFold != nil || journal.PackEject != nil {
		return nil
	}
	if err := restoreOne(paths.ManifestPath(root), journal.Manifest, journal.HadManifest, journal.ManifestMode); err != nil {
		return err
	}
	if err := restoreOne(paths.LockPath(root), journal.Lock, journal.HadLock, journal.LockMode); err != nil {
		return err
	}
	return removeDurable(path)
}

func canonicalDirectory(directory string) (string, error) {
	root, err := filepath.Abs(directory)
	if err != nil {
		return "", err
	}
	return filepath.EvalSymlinks(root)
}

// RecoverDefinition is a no-op without an interrupted restore and does not create registry storage.
func RecoverDefinition(home, directory string) error {
	root, err := filepath.Abs(filepath.Join(home, "registry"))
	if err != nil {
		return err
	}
	hash, err := paths.ProjectPathHash(directory)
	if err != nil {
		return err
	}
	path := filepath.Join(root, transactionsDir, hash+".json")
	if _, err := os.Lstat(path); os.IsNotExist(err) {
		return nil
	} else if err != nil {
		return err
	}
	return (&Store{root: root}).Recover(directory)
}

// PendingRestore reports an interrupted restore without changing project or registry files.
func PendingRestore(home, directory string) (bool, error) {
	root, err := filepath.Abs(filepath.Join(home, "registry"))
	if err != nil {
		return false, err
	}
	project, err := canonicalDirectory(directory)
	if err != nil {
		return false, err
	}
	hash, err := paths.ProjectPathHash(project)
	if err != nil {
		return false, err
	}
	data, err := readRegular(filepath.Join(root, transactionsDir, hash+".json"))
	if os.IsNotExist(err) {
		return false, nil
	}
	if err != nil {
		return false, err
	}
	var journal restoreJournal
	if err := json.Unmarshal(data, &journal); err != nil {
		return false, fmt.Errorf("parse interrupted restore journal")
	}
	if journal.ArtifactOperation != "" {
		return true, nil
	}
	if err := validateJournal(data, journal, project); err != nil {
		return false, err
	}
	return journal.PackFold == nil && journal.PackEject == nil, nil
}

func readRegularOptional(path string) ([]byte, bool, os.FileMode, error) {
	info, err := os.Lstat(path)
	if os.IsNotExist(err) {
		return nil, false, 0, nil
	}
	if err != nil {
		return nil, false, 0, err
	}
	if !info.Mode().IsRegular() || info.Mode()&os.ModeSymlink != 0 {
		return nil, false, 0, fmt.Errorf("registry file must be regular")
	}
	data, err := os.ReadFile(path)
	if os.IsNotExist(err) {
		return nil, false, 0, nil
	}
	return data, err == nil, info.Mode().Perm(), err
}

func readRequired(path string) ([]byte, error) {
	data, err := readRegular(path)
	if err != nil {
		return nil, err
	}
	return data, nil
}

func restoreOne(path string, data []byte, exists bool, mode os.FileMode) error {
	if !exists {
		if err := os.Remove(path); err != nil && !os.IsNotExist(err) {
			return err
		}
		return nil
	}
	return writeAtomic(path, data, mode)
}

// PackFold records a forward-only fold before capture so recovery can finish it.
// The two source files remain in the journal until Git has staged their removal.
type PackFold struct {
	Key, Directory, Revision string
}

func (s *Store) BeginPackFold(fold PackFold, revision Revision) error {
	root, err := canonicalDirectory(fold.Directory)
	if err != nil {
		return err
	}
	manifest, hadManifest, manifestMode, err := readRegularOptional(paths.ManifestPath(root))
	if err != nil {
		return err
	}
	lock, hadLock, lockMode, err := readRegularOptional(paths.LockPath(root))
	if err != nil {
		return err
	}
	if !hadManifest || !hadLock {
		return fmt.Errorf("fold needs agentpack.toml and pack.lock")
	}
	if revision.ID == "" {
		path, err := s.journalPath(root)
		if err != nil {
			return err
		}
		if _, err := os.Lstat(path); !os.IsNotExist(err) {
			if err != nil {
				return err
			}
			return ErrPreviewChanged
		}
	} else {
		expectedManifest, expectedLock, err := s.restoreBytes(revision)
		if err != nil {
			return err
		}
		if !sameTOML(manifest, expectedManifest) || !sameTOML(lock, expectedLock) {
			return ErrPreviewChanged
		}
		hash, err := paths.ProjectPathHash(root)
		if err != nil {
			return err
		}
		old, err := readRegular(filepath.Join(s.root, transactionsDir, hash+".json"))
		if err != nil {
			return err
		}
		var pending restoreJournal
		if err := json.Unmarshal(old, &pending); err != nil {
			return err
		}
		if err := validateJournal(old, pending, root); err != nil {
			return err
		}
		if pending.PackFold == nil || pending.PackFold.Key != fold.Key || !bytes.Equal(manifest, pending.Manifest) || !bytes.Equal(lock, pending.Lock) {
			return ErrPreviewChanged
		}
		fold.Revision = revision.ID
	}
	journal := restoreJournal{Project: root, Manifest: manifest, Lock: lock, HadManifest: true, HadLock: true, ManifestMode: manifestMode, LockMode: lockMode, PackFold: &fold}
	_, err = s.writeJournal(root, journal)
	return err
}

func (s *Store) PendingPackFolds() ([]PackFold, error) {
	journals, err := s.pendingPackJournals()
	var folds []PackFold
	for _, j := range journals {
		if j.PackFold != nil {
			folds = append(folds, *j.PackFold)
		}
	}
	return folds, err
}

func (s *Store) PendingPackEjects() ([]PackEject, error) {
	journals, err := s.pendingPackJournals()
	var ejects []PackEject
	for _, j := range journals {
		if j.PackEject != nil {
			ejects = append(ejects, *j.PackEject)
		}
	}
	return ejects, err
}

func (s *Store) pendingPackJournals() ([]restoreJournal, error) {
	entries, err := os.ReadDir(filepath.Join(s.root, transactionsDir))
	if os.IsNotExist(err) {
		return nil, nil
	}
	if err != nil {
		return nil, err
	}
	var journals []restoreJournal
	for _, entry := range entries {
		if filepath.Ext(entry.Name()) != ".json" {
			continue
		}
		data, err := readRegular(filepath.Join(s.root, transactionsDir, entry.Name()))
		if os.IsNotExist(err) {
			continue
		}
		if err != nil {
			return nil, err
		}
		var journal restoreJournal
		if err := json.Unmarshal(data, &journal); err != nil {
			return nil, err
		}
		if journal.PackFold != nil || journal.PackEject != nil {
			journals = append(journals, journal)
		}
	}
	return journals, nil
}

func (s *Store) CheckPackFold(fold PackFold, published bool) (string, error) {
	hash, err := paths.ProjectPathHash(fold.Directory)
	if err != nil {
		return "", err
	}
	path := filepath.Join(s.root, transactionsDir, hash+".json")
	data, err := readRegular(path)
	if os.IsNotExist(err) {
		return "", ErrPreviewChanged
	}
	if err != nil {
		return "", err
	}
	var journal restoreJournal
	if err := json.Unmarshal(data, &journal); err != nil {
		return "", err
	}
	root, err := canonicalDirectory(fold.Directory)
	if err != nil {
		return "", err
	}
	if err := validateJournal(data, journal, root); err != nil {
		return "", err
	}
	if journal.PackFold == nil || *journal.PackFold != fold {
		return "", ErrPreviewChanged
	}
	snapshot, err := readReviewSnapshot(root)
	if err != nil {
		return "", err
	}
	if !published && (!snapshot.hadManifest || !snapshot.hadLock) || snapshot.hadManifest && !bytes.Equal(snapshot.manifest, journal.Manifest) || snapshot.hadLock && !bytes.Equal(snapshot.lock, journal.Lock) {
		return "", ErrPreviewChanged
	}
	return path, nil
}

func (s *Store) FinishPackFold(fold PackFold, stage func() error) error {
	path, err := s.CheckPackFold(fold, true)
	if err != nil {
		return err
	}
	if err := stage(); err != nil {
		return err
	}
	return removeDurable(path)
}

// CheckPackDestination leaves a checkout's existing, different files in place.
func (s *Store) CheckPackDestination(revision Revision, directory string) (string, error) {
	current, err := readReviewSnapshot(directory)
	if err != nil {
		return "", err
	}
	if err := s.checkPackFiles(revision, current); err != nil {
		return "", err
	}
	return current.digest(directory, "restore:"+revision.AgentpackID+":"+revision.ID), nil
}

// MaterializedPackDigest stamps the snapshot that was checked against its revision.
func (s *Store) MaterializedPackDigest(revision Revision, directory string) (string, error) {
	current, err := readReviewSnapshot(directory)
	if err != nil {
		return "", err
	}
	if !current.hadManifest || !current.hadLock {
		return "", ErrPreviewChanged
	}
	if err := s.checkPackFiles(revision, current); err != nil {
		return "", err
	}
	return current.digest(directory, revision.ID), nil
}

func (s *Store) checkPackFiles(revision Revision, current reviewSnapshot) error {
	manifest, lock, err := s.restoreBytes(revision)
	if err != nil {
		return err
	}
	if current.hadManifest && !sameTOML(current.manifest, manifest) || current.hadLock && !sameTOML(current.lock, lock) {
		return fmt.Errorf("This checkout already has different pack files")
	}
	return nil
}

// PackEject records the original Git index entries and the location commit receipt.
type PackEject struct {
	Directory, FolderID, Token, Index string
}

func (s *Store) RecoverPackEject(eject PackEject, committed bool, restoreIndex func() error) error {
	path, err := s.journalPath(eject.Directory)
	if err != nil {
		return err
	}
	data, err := readRegular(path)
	if os.IsNotExist(err) {
		return nil
	}
	if err != nil {
		return err
	}
	var journal restoreJournal
	if err := json.Unmarshal(data, &journal); err != nil {
		return err
	}
	if err := validateJournal(data, journal, eject.Directory); err != nil {
		return err
	}
	if journal.PackEject == nil || *journal.PackEject != eject {
		return ErrPreviewChanged
	}
	if !committed {
		current, err := readReviewSnapshot(eject.Directory)
		if err != nil {
			return err
		}
		if !unchangedEjectFile(current.manifest, current.hadManifest, journal.Manifest, journal.HadManifest, journal.EjectManifest) || !unchangedEjectFile(current.lock, current.hadLock, journal.Lock, journal.HadLock, journal.EjectLock) {
			return ErrPreviewChanged
		}
		if err := errors.Join(restoreIndex(),
			restoreOne(paths.ManifestPath(eject.Directory), journal.Manifest, journal.HadManifest, journal.ManifestMode),
			restoreOne(paths.LockPath(eject.Directory), journal.Lock, journal.HadLock, journal.LockMode)); err != nil {
			return err
		}
	}
	return removeDurable(path)
}

func unchangedEjectFile(current []byte, present bool, original []byte, existed bool, target []byte) bool {
	return present == existed && bytes.Equal(current, original) || present && bytes.Equal(current, target)
}

// ArtifactTransactions locates checkout-local journals outside the worktree.
func (s *Store) ArtifactTransactions(checkout string) string {
	return filepath.Join(s.root, transactionsDir, "artifacts", fmt.Sprintf("%x", sha256.Sum256([]byte(checkout))))
}

var ErrArtifactMovePending = errors.New("a project artifact move needs recovery; retry the operation on the project page")

// GuardArtifactMove reserves the existing definition-journal slot. Launches
// and unrelated mutations fail closed if an artifact operation is interrupted.
func (s *Store) GuardArtifactMove(definition, operation string, active bool) error {
	if len(operation) != 32 || !validDigest(operation+operation) {
		return fmt.Errorf("invalid artifact operation")
	}
	path, err := s.journalPath(definition)
	if err != nil {
		return err
	}
	data, err := readRegular(path)
	if err == nil {
		var existing restoreJournal
		if json.Unmarshal(data, &existing) != nil || existing.Project != definition || existing.ArtifactOperation != operation {
			return ErrPreviewChanged
		}
		if !active {
			return removeDurable(path)
		}
		return nil
	}
	if !os.IsNotExist(err) || !active {
		if os.IsNotExist(err) {
			return nil
		}
		return err
	}
	// Omit restore-only fields so an older reader also refuses to use this definition.
	marker, err := json.Marshal(map[string]string{"project": definition, "artifact_operation": operation})
	if err != nil {
		return err
	}
	return writeAtomic(path, marker, 0o600)
}
