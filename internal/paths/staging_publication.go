package paths

import (
	"bytes"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"runtime"
	"strings"

	"github.com/gofrs/flock"
)

var ErrStagingPublicationPending = errors.New("staging publication was interrupted; run agentpack sync to recover it")

const (
	stagingPublicationName = "staging-default.publish"
	claudeMaterialized     = "materialized-default-claude.json"
	claudeLaunchState      = "launch-sync-default.claude-c857d09d.state"
)

// The pointer is the commit decision. Before it advances, restore the previous
// bytes. Afterwards, retain the new bytes. The records are private until the
// journal has been removed under the pointer guard.
type stagingPublication struct {
	Modes                string `json:"modes"`
	Old                  string `json:"old"`
	Next                 string `json:"next"`
	PreviousMaterialized string `json:"previousMaterialized"`
	PreviousLaunch       string `json:"previousLaunch"`
	Materialized         string `json:"materialized"`
	Launch               string `json:"launch"`
}

func (set GenerationSet) publicationReady() error {
	if set.journal == "" {
		return nil
	}
	if _, err := os.Lstat(set.journal); os.IsNotExist(err) {
		return nil
	} else if err != nil {
		return err
	}
	return ErrStagingPublicationPending
}

// LockStagingPublicationRead keeps a stage and its project-state records coherent
// for a read-only preflight. Existing launch leases still outlive this guard.
func LockStagingPublicationRead(project, mode string, holdsMutationLock bool) (func(), error) {
	if runtime.GOOS != "linux" || ModePathComponent(mode) != "default" {
		return func() {}, nil
	}
	state, err := ProjectStateDir(project)
	if err != nil {
		return nil, err
	}
	set := GenerationSet{journal: filepath.Join(state, stagingPublicationName)}
	if holdsMutationLock {
		return func() {}, set.publicationReady()
	}
	guard := flock.New(filepath.Join(state, "mutation.lock"), flock.SetFlag(os.O_RDWR))
	if err := guard.RLock(); os.IsNotExist(err) {
		// Publication requires a preexisting mutation lock.
		return func() {}, set.publicationReady()
	} else if err != nil {
		return nil, err
	}
	if err := set.publicationReady(); err != nil {
		_ = guard.Close()
		return nil, err
	}
	return func() { _ = guard.Close() }, nil
}

// RecoverStagingPublication runs with the project mutation lock held. It never
// repoints the stage or consumes Library and artifact journals.
func RecoverStagingPublication(state string) error {
	if runtime.GOOS != "linux" {
		return nil
	}
	journal := filepath.Join(state, stagingPublicationName)
	info, err := os.Lstat(journal)
	if os.IsNotExist(err) {
		return nil
	}
	if err != nil {
		return err
	}
	if !info.Mode().IsRegular() || info.Mode().Perm() != 0o600 || checkStagingOwnership(journal, info) != nil {
		return errors.New("unsafe staging publication journal")
	}
	data, err := ReadRegularMetadata(journal)
	if err != nil {
		return err
	}
	var txn stagingPublication
	if err := json.Unmarshal(data, &txn); err != nil {
		return fmt.Errorf("read interrupted staging publication: %w", err)
	}
	canonical, err := json.Marshal(txn)
	if err != nil || !bytes.Equal(canonical, data) || !txn.valid(filepath.Base(state)) {
		return errors.New("invalid staging publication journal")
	}
	for _, directory := range []string{filepath.Dir(txn.Modes), txn.Modes} {
		if err := checkStagingRoot(directory); err != nil {
			return err
		}
	}
	set := stagingGenerations(filepath.Join(txn.Modes, "default"))
	guard := set.guard(flock.SetFlag(os.O_RDWR))
	if err := guard.Lock(); err != nil {
		return err
	}
	defer guard.Close()
	pointer, err := ReadRegularMetadata(set.Pointer)
	if err != nil {
		return err
	}
	current := strings.TrimSpace(string(pointer))
	if current != txn.Old && current != txn.Next {
		return errors.New("staging pointer changed since interrupted publication")
	}
	if err := checkStagingRoot(filepath.Join(set.Directory, current)); err != nil {
		return err
	}
	type record struct{ name, previous, next, current string }
	records := []record{
		{name: claudeMaterialized, previous: txn.PreviousMaterialized, next: txn.Materialized},
		{name: claudeLaunchState, previous: txn.PreviousLaunch, next: txn.Launch},
	}
	for i := range records {
		rec := &records[i]
		rec.name = filepath.Join(state, rec.name)
		if info, err := os.Lstat(rec.name); err == nil {
			if !info.Mode().IsRegular() || info.Mode().Perm() != 0o600 || info.Size() == 0 || checkStagingOwnership(rec.name, info) != nil {
				return fmt.Errorf("unsafe staging record %s", rec.name)
			}
		}
		data, err := ReadRegularMetadata(rec.name)
		if err != nil && !os.IsNotExist(err) {
			return err
		}
		rec.current = string(data)
		if rec.current != rec.previous && rec.current != rec.next {
			return fmt.Errorf("staging record changed since interrupted publication: %s", rec.name)
		}
	}
	for _, rec := range records {
		want := rec.previous
		if current == txn.Next {
			want = rec.next
		}
		if rec.current == want {
			continue
		}
		if want == "" {
			err = removeStagingDurable(rec.name)
		} else {
			err = WriteAtomic(rec.name, []byte(want), 0o600, SyncFileAndParent)
		}
		if err != nil {
			return err
		}
	}
	// An interrupted rename may already be visible. Flush both directories
	// before removing the rollback record, even on a no-op recovery retry.
	if err := errors.Join(syncStagingDirectory(filepath.Dir(records[0].name)), syncStagingDirectory(set.Directory)); err != nil {
		return err
	}
	return removeStagingDurable(journal)
}

func (txn stagingPublication) valid(projectHash string) bool {
	modes := txn.Modes
	project := filepath.Dir(modes)
	if !filepath.IsAbs(modes) || filepath.Clean(modes) != modes || filepath.Base(modes) != "modes" ||
		(filepath.Base(project) != "agentpack-"+projectHash && (filepath.Base(project) != projectHash || filepath.Base(filepath.Dir(project)) != "projects")) {
		return false
	}
	generation := func(name string) bool {
		suffix, ok := strings.CutPrefix(name, "default-g-")
		return ok && suffix != "" && strings.Trim(suffix, "0123456789") == ""
	}
	if !generation(txn.Old) || !generation(txn.Next) || txn.Old == txn.Next {
		return false
	}
	validRecord := func(data, root string) bool {
		var state struct {
			Digest string `json:"digest"`
			Root   string `json:"root,omitempty"`
		}
		if json.Unmarshal([]byte(data), &state) != nil || state.Root != root {
			return false
		}
		digest := state.Digest
		if root == "" {
			var ok bool
			digest, ok = strings.CutPrefix(digest, "sha256:")
			if !ok {
				return false
			}
		}
		decoded, err := hex.DecodeString(digest)
		return err == nil && len(decoded) == 32 && strings.ToLower(digest) == digest
	}
	return validRecord(txn.Materialized, "") && validRecord(txn.PreviousMaterialized, "") &&
		validRecord(txn.Launch, filepath.Join(modes, txn.Next)) &&
		(txn.PreviousLaunch == "" || validRecord(txn.PreviousLaunch, filepath.Join(modes, txn.Old)))
}

func removeStagingDurable(path string) error {
	if err := os.Remove(path); err != nil {
		return err
	}
	return syncStagingDirectory(filepath.Dir(path))
}

func syncStagingDirectory(path string) error {
	parent, err := os.Open(path)
	if err != nil {
		return err
	}
	return errors.Join(parent.Sync(), parent.Close())
}
