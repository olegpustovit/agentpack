package mesh

import (
	"context"
	"database/sql"
	"errors"

	"github.com/olegpustovit/agentpack/internal/registry"
	"github.com/olegpustovit/agentpack/internal/state"
)

// PrepareMeshJoin closes the claim window before the local operator approves a peer.
// A failed enrollment leaves it closed; repeating the same join safely retries.
func PrepareMeshJoin(ctx context.Context, store *state.Store, peer string) error {
	if err := registry.ValidatePeer(peer); err != nil {
		return err
	}
	return state.Transaction(ctx, store.DB, func(tx *sql.Tx) error {
		var users int
		var previous, local string
		if err := tx.QueryRowContext(ctx, "SELECT count(*) FROM users").Scan(&users); err != nil {
			return err
		}
		if users != 0 {
			return errors.New("gateway already has accounts; enroll it through the owner's replication settings")
		}
		if err := tx.QueryRowContext(ctx, "SELECT join_peer,node_id FROM local_node WHERE id=1").Scan(&previous, &local); err != nil {
			return err
		}
		if peer == local {
			return errors.New("cannot join this machine to itself")
		}
		if previous != "" && previous != peer {
			return errors.New("a join to another peer is already pending")
		}
		_, err := tx.ExecContext(ctx, "UPDATE local_node SET join_peer=? WHERE id=1", peer)
		return err
	})
}

// Enrolled reports whether the peer can use replication endpoints. State transport requires mesh enrollment.
func Enrolled(store *registry.Store, id string, stateTransport bool) bool {
	if store == nil || id == "" {
		return false
	}
	peer, _ := store.Peer(id)
	if stateTransport {
		return peer.Mesh
	}
	return peer.Node != ""
}

// Enroll pairs an allowed peer, optionally closing an unclaimed gateway's join window first.
func Enroll(ctx context.Context, store *state.Store, library *registry.Store, peer string, join bool) error {
	var claimed bool
	if err := store.Reader.QueryRowContext(ctx, "SELECT EXISTS(SELECT 1 FROM users) OR (SELECT join_peer<>'' FROM local_node WHERE id=1)").Scan(&claimed); err != nil {
		return err
	}
	if join && !claimed {
		if err := PrepareMeshJoin(ctx, store, peer); err != nil {
			return err
		}
	}
	return library.EnrollPeer(peer)
}
