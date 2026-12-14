package registry

import (
	"bytes"
	"context"
	"database/sql"
	"errors"
	"strings"

	"github.com/olegpustovit/agentpack/internal/state"
	"github.com/olegpustovit/agentpack/internal/vaultfence"
)

var errJoinHasAccounts = errors.New("gateway already has accounts; enroll it through the owner's replication settings")
var errJoinSelf = errors.New("cannot join this machine to itself")
var errJoinPending = errors.New("a join to another peer is already pending")

type authorityQuery interface {
	QueryRowContext(context.Context, string, ...any) *sql.Row
}

func meshAuthorityBinding(ctx context.Context, db authorityQuery) (id, actor string, pin []byte, err error) {
	var exists bool
	if err = db.QueryRowContext(ctx, "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='local_vault_authority' AND type='table')").Scan(&exists); err != nil || !exists {
		return
	}
	err = db.QueryRowContext(ctx, "SELECT authority,node_id,authority_pin FROM local_vault_authority WHERE singleton=1").Scan(&id, &actor, &pin)
	return
}

// StagedVaultAuthority reports whether this state database requires the fence.
func StagedVaultAuthority(ctx context.Context, store *state.Store) (bool, error) {
	id, _, _, err := meshAuthorityBinding(ctx, store.Reader)
	return id != "", err
}

// StageMeshAuthority persists a fail-closed binding and attaches a client to
// this registry handle. Separate processes must attach their own client.
func (s *Store) StageMeshAuthority(ctx context.Context, client *vaultfence.Client) error {
	if client == nil {
		return vaultfence.ErrDenied
	}
	err := state.Transaction(ctx, s.sql.DB, func(tx *sql.Tx) error {
		var local string
		if err := tx.QueryRowContext(ctx, "SELECT node_id FROM local_node WHERE id=1").Scan(&local); err != nil {
			return err
		}
		if client.Actor() != local || strings.HasPrefix(local, "site:") {
			return vaultfence.ErrDenied
		}
		if _, err := tx.ExecContext(ctx, "CREATE TABLE IF NOT EXISTS local_vault_authority(singleton INTEGER PRIMARY KEY CHECK(singleton=1),authority TEXT NOT NULL,node_id TEXT NOT NULL,authority_pin BLOB NOT NULL CHECK(length(authority_pin)=32))"); err != nil {
			return err
		}
		pin := client.Pin()
		if _, err := tx.ExecContext(ctx, "INSERT INTO local_vault_authority(singleton,authority,node_id,authority_pin) VALUES(1,?,?,?) ON CONFLICT(singleton) DO NOTHING", client.ID(), local, pin[:]); err != nil {
			return err
		}
		id, actor, fingerprint, err := meshAuthorityBinding(ctx, tx)
		if err != nil {
			return err
		}
		if id != client.ID() || actor != local || !bytes.Equal(fingerprint, pin[:]) {
			return vaultfence.ErrDenied
		}
		return nil
	})
	if err == nil {
		s.vaultAuthority.Store(client)
	}
	return err
}

func (s *Store) VaultAuthority(ctx context.Context) (*vaultfence.Client, error) {
	id, actor, pin, err := meshAuthorityBinding(ctx, s.sql.Reader)
	if err != nil || id == "" {
		return nil, err
	}
	client := s.vaultAuthority.Load()
	if !sameMeshAuthority(client, id, actor, pin) {
		return nil, vaultfence.ErrUnavailable
	}
	return client, nil
}

func (s *Store) changeMesh(ctx context.Context, node string, kind vaultfence.Kind, write func(*sql.Tx) error) error {
	client, err := s.VaultAuthority(ctx)
	if err != nil {
		return err
	}
	mutate := func() error {
		return state.Transaction(ctx, s.sql.DB, func(tx *sql.Tx) error {
			id, actor, pin, err := meshAuthorityBinding(ctx, tx)
			if err != nil {
				return err
			}
			if id != "" && (!sameMeshAuthority(client, id, actor, pin)) {
				return vaultfence.ErrUnavailable
			}
			return write(tx)
		})
	}
	if client == nil {
		return mutate()
	}
	op := vaultfence.NewOperation(kind, node, 0)
	grant, err := client.Begin(ctx, op)
	if err != nil {
		return err
	}
	if err := client.Start(ctx, grant); err != nil {
		return err
	}
	err = mutate()
	if err != nil && !errors.Is(err, ErrPeerRemoved) && !errors.Is(err, errJoinHasAccounts) && !errors.Is(err, errJoinSelf) && !errors.Is(err, errJoinPending) {
		return err
	}
	return errors.Join(err, client.Finish(ctx, grant))
}

func sameMeshAuthority(client *vaultfence.Client, id, actor string, pin []byte) bool {
	if client == nil || client.ID() != id || client.Actor() != actor {
		return false
	}
	pinned := client.Pin()
	return bytes.Equal(pinned[:], pin)
}
