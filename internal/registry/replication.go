package registry

import (
	"bytes"
	"context"
	"crypto/sha256"
	"database/sql"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"regexp"
	"slices"
	"sort"
	"strings"
	"time"

	"github.com/olegpustovit/agentpack/internal/lockfile"
	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/state"
	"github.com/olegpustovit/agentpack/internal/vaultfence"
)

type Tombstone struct {
	ID        string    `json:"id"`
	Schema    int       `json:"schema"`
	Agentpack string    `json:"agentpack_id"`
	Revisions []string  `json:"revisions"`
	CreatedAt time.Time `json:"created_at"`
}

type PeerReplica struct {
	Node string `json:"node"`
	Mesh bool   `json:"mesh"`
}

var peerName = regexp.MustCompile(`^[A-Za-z0-9._:-]{1,128}$`)

func ValidatePeer(node string) error {
	if !peerName.MatchString(node) || node == "." || node == ".." {
		return fmt.Errorf("invalid peer identity")
	}
	return nil
}

type MeshEnrollment uint8

const (
	enrollApproved MeshEnrollment = iota
	EnrollOnContact
	EnrollDiscoveredOwner
	EnrollOwnerAdd
	EnrollAccountJoin
)

var ErrPeerRemoved = errors.New("peer was removed by the owner")

// EnrollPeer records an explicit approval without changing local account setup.
func (s *Store) EnrollPeer(node string) error {
	return s.EnrollMeshPeer(context.Background(), node, enrollApproved)
}

// EnrollMeshPeer commits local enrollment and any pending account join together.
// This transaction orders changes on this database only.
func (s *Store) EnrollMeshPeer(ctx context.Context, node string, mode MeshEnrollment) error {
	if err := ValidatePeer(node); err != nil {
		return err
	}
	if mode > EnrollAccountJoin {
		return errors.New("invalid mesh enrollment mode")
	}
	automatic := mode == EnrollOnContact || mode == EnrollDiscoveredOwner
	return s.changeMesh(ctx, node, vaultfence.Membership, func(tx *sql.Tx) error {
		result, err := tx.ExecContext(ctx, `INSERT INTO registry_peers(node_id,mesh,removed) VALUES (?,1,0)
 ON CONFLICT(node_id) DO UPDATE SET mesh=1,removed=0 WHERE NOT ? OR registry_peers.removed=0`, node, automatic)
		if err != nil {
			return err
		}
		changed, err := result.RowsAffected()
		if err != nil {
			return err
		}
		if changed == 0 {
			return ErrPeerRemoved
		}
		if mode == EnrollOnContact || mode == enrollApproved {
			return nil
		}
		var hasAccounts bool
		var pending, local string
		if err := tx.QueryRowContext(ctx, "SELECT EXISTS(SELECT 1 FROM users),join_peer,node_id FROM local_node WHERE id=1").Scan(&hasAccounts, &pending, &local); err != nil {
			return err
		}
		if mode != EnrollAccountJoin && (hasAccounts || pending != "") {
			return nil
		}
		if hasAccounts {
			return errJoinHasAccounts
		}
		if node == local {
			return errJoinSelf
		}
		if pending != "" && pending != node {
			return errJoinPending
		}
		_, err = tx.ExecContext(ctx, "UPDATE local_node SET join_peer=? WHERE id=1", node)
		return err
	})
}

func (s *Store) EnrollOwnMachine(node string) error {
	if err := ValidatePeer(node); err != nil {
		return err
	}
	_, err := s.sql.DB.Exec("INSERT OR IGNORE INTO registry_peers(node_id) VALUES (?)", node)
	return err
}

func (s *Store) ListPeers() ([]PeerReplica, error) {
	rows, err := s.sql.Reader.Query("SELECT node_id,mesh FROM registry_peers WHERE removed=0 ORDER BY node_id")
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	peers := []PeerReplica{}
	for rows.Next() {
		var p PeerReplica
		if err := rows.Scan(&p.Node, &p.Mesh); err != nil {
			return nil, err
		}
		peers = append(peers, p)
	}
	return peers, rows.Err()
}

// Peer returns an enrolled (not removed) peer; Node is "" when there is none.
func (s *Store) Peer(node string) (PeerReplica, error) {
	peer := PeerReplica{}
	err := s.sql.Reader.QueryRow("SELECT node_id,mesh FROM registry_peers WHERE node_id=? AND removed=0", node).Scan(&peer.Node, &peer.Mesh)
	if errors.Is(err, sql.ErrNoRows) {
		return PeerReplica{}, nil
	}
	return peer, err
}

func (s *Store) RemovePeer(node string) error {
	return s.RemoveMeshPeer(context.Background(), node)
}

func (s *Store) RemoveMeshPeer(ctx context.Context, node string) error {
	if err := ValidatePeer(node); err != nil {
		return err
	}
	return s.changeMesh(ctx, node, vaultfence.Removal, func(tx *sql.Tx) error {
		_, err := tx.ExecContext(ctx, "INSERT INTO registry_peers(node_id,removed) VALUES (?,1) ON CONFLICT(node_id) DO UPDATE SET removed=1,mesh=0", node)
		return err
	})
}

type importedObject struct {
	id            string
	data          []byte
	packageRecord *Package
	revision      *Revision
	name          *nameRevision
	tombstone     *Tombstone
}

func decodeImported(data []byte) (importedObject, error) {
	obj := importedObject{data: append([]byte(nil), data...)}
	sum := sha256.Sum256(data)
	obj.id = hex.EncodeToString(sum[:])
	var shape map[string]json.RawMessage
	if err := json.Unmarshal(data, &shape); err != nil {
		return obj, fmt.Errorf("invalid registry object JSON")
	}
	var kind string
	_ = json.Unmarshal(shape["object_type"], &kind)
	if handled, err := decodeSavedObject(kind, data); handled {
		return obj, err
	}
	if _, isName := shape["object_type"]; isName {
		var name nameRevision
		if err := json.Unmarshal(data, &name); err != nil || name.ObjectType != nameObjectType || name.Schema != objectSchema || !validID(name.Agentpack) || strings.TrimSpace(name.Name) == "" || obs.CredentialShaped(name.Name) || name.Node == "" || obs.CredentialShaped(name.Node) || name.CreatedAt.IsZero() || !canonicalObject(data, name) {
			return obj, fmt.Errorf("invalid registry agentpack name object")
		}
		name.ID = obj.id
		obj.name = &name
		return obj, nil
	}
	var revision Revision
	if _, isRevision := shape["manifest"]; isRevision {
		if err := json.Unmarshal(data, &revision); err != nil {
			return obj, fmt.Errorf("invalid registry revision JSON")
		}
		// Phase 3 objects had no schema field; zero denotes that known legacy form.
		if (revision.Schema != 0 && revision.Schema != objectSchema) || !validID(revision.AgentpackID) || !validSavedSource(revision) {
			return obj, fmt.Errorf("invalid registry revision schema or owner")
		}
		cleanManifest, manifestSecrets, err := normalizeTOML([]byte(revision.Manifest))
		if err != nil || !sameTOML(cleanManifest, []byte(revision.Manifest)) {
			return obj, fmt.Errorf("registry revision contains unredacted or invalid manifest data")
		}
		cleanLock, lockSecrets, err := normalizeTOML([]byte(revision.Lock))
		if err != nil || !sameTOML(cleanLock, []byte(revision.Lock)) {
			return obj, fmt.Errorf("registry revision contains unredacted or invalid lock data")
		}
		if revision.NeedsLocalConfiguration != (len(manifestSecrets)+len(lockSecrets) > 0) {
			return obj, fmt.Errorf("registry revision configuration marker mismatch")
		}
		if _, err := validateSnapshot(cleanManifest, cleanLock); err != nil {
			return obj, fmt.Errorf("invalid registry revision snapshot")
		}
		for _, value := range []string{revision.Project, revision.SourceNode, revision.Label} {
			if value != "<local>" && obs.CredentialShaped(value) {
				return obj, fmt.Errorf("registry revision contains credential-shaped metadata")
			}
		}
		if !canonicalObject(data, revision) {
			return obj, fmt.Errorf("registry revision is not canonical")
		}
		obj.revision = &revision
		return obj, nil
	}
	var pkg Package
	if _, isPackage := shape["module"]; isPackage {
		if err := json.Unmarshal(data, &pkg); err != nil {
			return obj, fmt.Errorf("invalid registry package JSON")
		}
		if (pkg.Schema != 0 && pkg.Schema != objectSchema) || pkg.Commit == "" || !validCacheKey(pkg.CacheKey) || (pkg.Kind != string(lockfile.PackageSkill) && pkg.Kind != string(lockfile.PackagePlugin)) || (pkg.ContentHash != "" && !lockfile.ValidContentHash(pkg.ContentHash)) {
			return obj, fmt.Errorf("invalid registry package object")
		}
		for _, value := range []string{pkg.Module, pkg.Commit, pkg.URL, pkg.Owner, pkg.Repo, pkg.Path, pkg.CacheKey, pkg.Name, pkg.SourceNode, pkg.Project} {
			if value != "<local>" && obs.CredentialShaped(value) {
				return obj, fmt.Errorf("registry package contains credential-shaped metadata")
			}
		}
		if !canonicalObject(data, pkg) {
			return obj, fmt.Errorf("registry package is not canonical")
		}
		obj.packageRecord = &pkg
		return obj, nil
	}
	var tombstone Tombstone
	if _, isTombstone := shape["revisions"]; isTombstone {
		if err := json.Unmarshal(data, &tombstone); err != nil {
			return obj, fmt.Errorf("invalid registry tombstone JSON")
		}
		if tombstone.Schema != objectSchema || !validID(tombstone.Agentpack) || tombstone.CreatedAt.IsZero() || !canonicalTombstone(data, tombstone) {
			return obj, fmt.Errorf("invalid registry tombstone")
		}
		for _, revisionID := range tombstone.Revisions {
			if !validDigest(revisionID) {
				return obj, fmt.Errorf("invalid tombstone revision digest")
			}
		}
		obj.tombstone = &tombstone
		return obj, nil
	}
	return obj, fmt.Errorf("unsupported registry object schema")
}

func canonicalObject(data []byte, value any) bool {
	canonical, err := marshalObject(value)
	return err == nil && bytes.Equal(data, canonical)
}

func canonicalTombstone(data []byte, tombstone Tombstone) bool {
	tombstone.ID = ""
	tombstone.Revisions = sorted(tombstone.Revisions)
	canonical, err := json.Marshal(tombstone)
	return err == nil && bytes.Equal(data, canonical)
}

func (s *Store) DeleteAgentpack(id string) (Tombstone, error) {
	return s.deleteAgentpack(id, false)
}

func (s *Store) DeleteSavedPackage(id string) error {
	_, err := s.deleteAgentpack(id, true)
	return err
}

func (s *Store) deleteAgentpack(id string, saved bool) (Tombstone, error) {
	var result Tombstone
	err := s.withLock(func() error {
		idx, err := s.readIndex()
		if err != nil {
			return err
		}
		pack, ok := idx.Agentpacks[id]
		if !ok || pack.saved != saved {
			if saved {
				tombstone, exists, err := s.tombstoneFor(id)
				if err != nil {
					return err
				}
				if exists && len(tombstone.Revisions) > 0 {
					revision, err := s.readRevision(tombstone.Revisions[0])
					if err == nil && revision.SavedPackage != nil {
						result = tombstone
						return nil
					}
				}
			}
			return ErrNotFound
		}
		result = Tombstone{Schema: objectSchema, Agentpack: id, Revisions: sorted(pack.Revisions), CreatedAt: time.Now().UTC()}
		data, err := json.Marshal(result)
		if err != nil {
			return err
		}
		sum := sha256.Sum256(data)
		result.ID = hex.EncodeToString(sum[:])
		if err := s.storeObject("registry_tombstones", result.ID, data); err != nil {
			return err
		}
		_, err = s.sql.DB.Exec("DELETE FROM registry_heads WHERE agentpack_id=?", id)
		return err
	})
	return result, err
}

func (s *Store) readTombstone(id string) (Tombstone, error) {
	var tombstone Tombstone
	if !validDigest(id) {
		return tombstone, fmt.Errorf("invalid tombstone digest")
	}
	var data []byte
	err := s.sql.Reader.QueryRow("SELECT body FROM registry_tombstones WHERE digest=?", id).Scan(&data)
	if errors.Is(err, sql.ErrNoRows) {
		return tombstone, os.ErrNotExist
	}
	if err != nil {
		return tombstone, err
	}
	obj, err := decodeImported(data)
	if err != nil || obj.id != id || obj.tombstone == nil {
		return tombstone, fmt.Errorf("invalid registry tombstone object")
	}
	tombstone = *obj.tombstone
	tombstone.ID = id
	return tombstone, nil
}

func (s *Store) tombstoneFor(agentpackID string) (Tombstone, bool, error) {
	entries, err := s.storedIDs("registry_tombstones")
	if err != nil {
		return Tombstone{}, false, err
	}
	for _, id := range entries {
		tombstone, err := s.readTombstone(id)
		if err != nil {
			return Tombstone{}, false, err
		}
		if tombstone.Agentpack == agentpackID {
			return tombstone, true, nil
		}
	}
	return Tombstone{}, false, nil
}

// CollectGarbage removes what each tombstone deletes, one state transaction per tombstone; the
// SQLite write lock serializes it, so it takes no registry file lock.
func (s *Store) CollectGarbage() ([]string, error) {
	entries, err := s.storedIDs("registry_tombstones")
	if err != nil {
		return nil, err
	}
	var removed []string
	for _, id := range entries {
		tombstone, err := s.readTombstone(id)
		if err != nil {
			return nil, err
		}
		if err := state.Transaction(context.Background(), s.sql.DB, func(tx *sql.Tx) error {
			ids, err := s.collectTombstone(tx, tombstone)
			removed = append(removed, ids...)
			return err
		}); err != nil {
			return nil, err
		}
	}
	sort.Strings(removed)
	return removed, nil
}

func (s *Store) collectTombstone(tx *sql.Tx, tombstone Tombstone) ([]string, error) {
	var retained bool
	if err := tx.QueryRow(`SELECT EXISTS(SELECT 1 FROM registry_objects WHERE json_extract(body,'$.agentpack_id')=? AND json_type(body,'$.saved_package')='object')`, tombstone.Agentpack).Scan(&retained); err != nil || retained {
		return nil, err
	}
	var needed bool
	if err := tx.QueryRow(`SELECT
 EXISTS(SELECT 1 FROM registry_objects WHERE json_extract(body,'$.agentpack_id')=?)
 OR EXISTS(SELECT 1 FROM registry_names WHERE json_extract(body,'$.agentpack_id')=?)
 OR EXISTS(SELECT 1 FROM registry_heads WHERE agentpack_id=?)
 OR EXISTS(SELECT 1 FROM registry_bindings b,registry_tombstones t,json_each(t.body,'$.revisions') r
 WHERE t.digest=? AND b.revision_id=r.value)`, tombstone.Agentpack, tombstone.Agentpack, tombstone.Agentpack, tombstone.ID).Scan(&needed); err != nil || !needed {
		return nil, err
	}
	// CRR retains deletion clocks, so an offline peer can learn collection without a separate receipt protocol.
	revisionIDs := map[string]bool{}
	nameIDs := map[string]bool{}
	for _, id := range tombstone.Revisions {
		revisionIDs[id] = true
	}
	rows, err := tx.Query(`SELECT digest,0 FROM registry_objects WHERE json_extract(body,'$.agentpack_id')=?
 UNION ALL SELECT digest,1 FROM registry_names WHERE json_extract(body,'$.agentpack_id')=?`, tombstone.Agentpack, tombstone.Agentpack)
	if err != nil {
		return nil, err
	}
	for rows.Next() {
		var id string
		var name bool
		if err := rows.Scan(&id, &name); err != nil {
			rows.Close()
			return nil, err
		}
		if name {
			nameIDs[id] = true
		} else {
			revisionIDs[id] = true
		}
	}
	if err := errors.Join(rows.Err(), rows.Close()); err != nil {
		return nil, err
	}
	packageIDs := map[string]bool{}
	for revisionID := range revisionIDs {
		if revision, err := s.readRevision(revisionID); err == nil {
			for _, packageID := range revision.PackageIDs {
				packageIDs[packageID] = true
			}
		} else if !os.IsNotExist(err) {
			return nil, err
		}
	}
	var removed []string
	for nameID := range nameIDs {
		if err := s.removeObject(tx, nameID); err != nil {
			return nil, err
		}
		removed = append(removed, nameID)
	}
	for revisionID := range revisionIDs {
		if err := s.removeObject(tx, revisionID); err != nil {
			return nil, err
		}
		removed = append(removed, revisionID)
		if _, err := tx.Exec("DELETE FROM registry_bindings WHERE revision_id=?", revisionID); err != nil {
			return nil, err
		}
	}
	for packageID := range packageIDs {
		referenced, err := s.packageReferencedOutside(tombstone.Agentpack, packageID)
		if err != nil {
			return nil, err
		}
		if referenced {
			continue
		}
		if err := s.removeObject(tx, packageID); err != nil {
			return nil, err
		}
		removed = append(removed, packageID)
	}
	_, err = tx.Exec("DELETE FROM registry_heads WHERE agentpack_id=?", tombstone.Agentpack)
	return removed, err
}

func (s *Store) packageReferencedOutside(deletedAgentpack, packageID string) (bool, error) {
	rows, err := s.sql.Reader.Query(`SELECT digest FROM registry_objects
 WHERE json_extract(body,'$.agentpack_id')<>? AND EXISTS (
 SELECT 1 FROM json_each(body,'$.package_ids') WHERE value=?)`, deletedAgentpack, packageID)
	if err != nil {
		return true, err
	}
	defer rows.Close()
	for rows.Next() {
		var id string
		if err := rows.Scan(&id); err != nil {
			return true, err
		}
		r, err := s.readRevision(id)
		if err != nil {
			return true, err
		}
		if slices.Contains(r.PackageIDs, packageID) {
			return true, nil
		}
	}
	return false, rows.Err()
}

func (s *Store) revisionHeads(ids []string) ([]string, error) {
	parents := map[string]bool{}
	for _, id := range ids {
		r, err := s.readRevision(id)
		if err != nil {
			return nil, err
		}
		for _, parent := range r.ParentIDs {
			parents[parent] = true
		}
	}
	heads := make([]string, 0, len(ids))
	for _, id := range ids {
		if !parents[id] {
			heads = append(heads, id)
		}
	}
	sort.Strings(heads)
	return heads, nil
}

func (s *Store) Heads(id string) ([]string, error) {
	pack, _, err := s.Get(id)
	if err != nil {
		return nil, err
	}
	return append([]string(nil), pack.Heads...), nil
}
