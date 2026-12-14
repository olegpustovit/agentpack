// Package vaultfence implements the staged fixed Vault authority.
package vaultfence

import (
	"context"
	"crypto/rand"
	"database/sql"
	"errors"
	"slices"

	"github.com/olegpustovit/agentpack/internal/native"
	"github.com/olegpustovit/agentpack/internal/state"
)

var ErrDenied = errors.New("vault authority denied operation")
var ErrBusy = errors.New("vault authority has an unresolved operation")
var ErrState = errors.New("vault authority operation changed phase")

type Kind string

const (
	Membership    Kind = "membership"
	Removal       Kind = "removal"
	Rotation      Kind = "rotation"
	Write         Kind = "write"
	OAuthExchange Kind = "oauth_exchange"
)

type Phase string

const (
	Reserved Phase = "reserved"
	Started  Phase = "started"
	Finished Phase = "finished"
	Canceled Phase = "canceled"
)

type Reader struct {
	native.SecretCapability
	Revision uint8
}

type Member struct {
	ID     string
	Reader Reader
}

type Operation struct {
	ID         string
	Kind       Kind
	Subject    string
	Generation int64
}

func NewOperation(kind Kind, subject string, generation int64) Operation {
	return Operation{ID: rand.Text(), Kind: kind, Subject: subject, Generation: generation}
}

type Grant struct {
	Operation
	Epoch int64
	Phase Phase
}

type Authority struct {
	store  *state.Store
	id     string
	reader Reader
}

// Initialize explicitly prepares a new, isolated authority database.
func Initialize(ctx context.Context, store *state.Store, id string, reader Reader) (*Authority, error) {
	if id == "" || reader.Revision == 0 || native.CheckSecretWritePreflight(reader.SecretCapability, nil, nil) != nil {
		return nil, ErrDenied
	}
	err := state.Transaction(ctx, store.DB, func(tx *sql.Tx) error {
		for _, statement := range []string{
			"CREATE TABLE IF NOT EXISTS vault_authority(id TEXT PRIMARY KEY NOT NULL, singleton INTEGER NOT NULL DEFAULT 1 UNIQUE CHECK(singleton=1), epoch INTEGER NOT NULL CHECK(typeof(epoch)='integer' AND epoch>0),revision INTEGER NOT NULL,version INTEGER NOT NULL,key_id TEXT NOT NULL)",
			"CREATE TABLE IF NOT EXISTS vault_authority_members(id TEXT PRIMARY KEY NOT NULL)",
			"CREATE TABLE IF NOT EXISTS vault_authority_operations(id TEXT PRIMARY KEY NOT NULL,actor TEXT NOT NULL,kind TEXT NOT NULL,subject TEXT NOT NULL,generation INTEGER NOT NULL,epoch INTEGER NOT NULL,phase TEXT NOT NULL CHECK(phase IN ('reserved','started','finished','canceled')))",
			"CREATE UNIQUE INDEX IF NOT EXISTS vault_authority_single_operation ON vault_authority_operations((1)) WHERE phase IN ('reserved','started')",
		} {
			if _, err := tx.ExecContext(ctx, statement); err != nil {
				return err
			}
		}
		if _, err := tx.ExecContext(ctx, "INSERT INTO vault_authority(id,epoch,revision,version,key_id) VALUES(?,1,?,?,?)", id, reader.Revision, reader.Version, reader.KeyID); err != nil {
			return err
		}
		return nil
	})
	if err != nil {
		return nil, err
	}
	return &Authority{store: store, id: id, reader: reader}, nil
}

// Open reopens a previously initialized authority. A missing database or
// different identity cannot be bootstrap authority for any pending rotation.
func Open(ctx context.Context, store *state.Store, id string, reader Reader) (*Authority, error) {
	var expected Reader
	var pinned string
	if err := store.Reader.QueryRowContext(ctx, "SELECT id,revision,version,key_id FROM vault_authority").Scan(&pinned, &expected.Revision, &expected.Version, &expected.KeyID); err != nil {
		return nil, err
	}
	if pinned != id || expected != reader {
		return nil, ErrDenied
	}
	return &Authority{store: store, id: id, reader: reader}, nil
}

// Pending is available only to the authority operator, for explicit recovery.
func (a *Authority) Pending(ctx context.Context) (string, Grant, error) {
	var actor string
	var g Grant
	err := a.store.Reader.QueryRowContext(ctx, "SELECT actor,id,kind,subject,generation,epoch,phase FROM vault_authority_operations WHERE phase IN ('reserved','started')").Scan(&actor, &g.ID, &g.Kind, &g.Subject, &g.Generation, &g.Epoch, &g.Phase)
	return actor, g, err
}

// ReplaceMembers is an administrative operation. The caller supplies evidence
// from verified peer probes. Ordinary protocol clients cannot change the roster.
func (a *Authority) ReplaceMembers(ctx context.Context, epoch int64, members []Member) error {
	ids := make([]string, 0, len(members))
	for _, member := range members {
		if !validID(member.ID) || member.Reader != a.reader || slices.Contains(ids, member.ID) {
			return ErrDenied
		}
		ids = append(ids, member.ID)
	}
	return state.Transaction(ctx, a.store.DB, func(tx *sql.Tx) error {
		current, err := authorityEpoch(ctx, tx)
		if err != nil {
			return err
		}
		if current != epoch {
			return ErrState
		}
		if err := requireIdle(ctx, tx); err != nil {
			return err
		}
		if _, err := tx.ExecContext(ctx, "DELETE FROM vault_authority_members"); err != nil {
			return err
		}
		for _, id := range ids {
			if _, err := tx.ExecContext(ctx, "INSERT INTO vault_authority_members(id) VALUES (?)", id); err != nil {
				return err
			}
		}
		return advance(ctx, tx)
	})
}

func (a *Authority) begin(ctx context.Context, actor string, op Operation, reader Reader, verifiedEpoch int64) (Grant, error) {
	switch op.Kind {
	case Membership, Removal, Write:
		if op.Generation != 0 {
			return Grant{}, ErrDenied
		}
	case Rotation:
		if op.Generation <= 0 {
			return Grant{}, ErrDenied
		}
	case OAuthExchange:
		if expected, err := oauthExchangeOperation(op.Subject); err != nil || op != expected {
			return Grant{}, ErrDenied
		}
	default:
		return Grant{}, ErrDenied
	}
	if !validID(op.ID) || !validID(op.Subject) || reader != a.reader {
		return Grant{}, ErrDenied
	}
	var result Grant
	err := state.Transaction(ctx, a.store.DB, func(tx *sql.Tx) error {
		if err := requireMember(ctx, tx, actor); err != nil {
			return err
		}
		prior, err := readGrant(ctx, tx, actor, op.ID)
		if err == nil {
			if prior.Operation != op {
				return ErrState
			}
			result = prior
			return nil
		}
		if !errors.Is(err, sql.ErrNoRows) {
			return err
		}
		if op.Kind == Membership {
			if err := requireMember(ctx, tx, op.Subject); err != nil {
				return err
			}
		}
		if op.Kind == Rotation {
			var published bool
			if err := tx.QueryRowContext(ctx, "SELECT EXISTS(SELECT 1 FROM vault_authority_operations WHERE kind='rotation' AND phase='finished' AND subject=? AND generation>=?)", op.Subject, op.Generation).Scan(&published); err != nil {
				return err
			}
			if published {
				return ErrState
			}
		}
		if err := requireIdle(ctx, tx); err != nil {
			return err
		}
		epoch, err := authorityEpoch(ctx, tx)
		if err != nil {
			return err
		}
		if verifiedEpoch != 0 && verifiedEpoch != epoch {
			return ErrState
		}
		_, err = tx.ExecContext(ctx, "INSERT INTO vault_authority_operations(id,actor,kind,subject,generation,epoch,phase) VALUES (?,?,?,?,?,?,'reserved') ON CONFLICT(id) DO NOTHING", op.ID, actor, op.Kind, op.Subject, op.Generation, epoch)
		if err != nil {
			return err
		}
		result, err = readGrant(ctx, tx, actor, op.ID)
		if errors.Is(err, sql.ErrNoRows) {
			return ErrState
		}
		return err
	})
	if err != nil {
		return Grant{}, err
	}
	return result, nil
}

func (a *Authority) transition(ctx context.Context, actor string, op Operation, expectedEpoch int64, action string) (Grant, error) {
	var result Grant
	err := state.Transaction(ctx, a.store.DB, func(tx *sql.Tx) error {
		if err := requireMember(ctx, tx, actor); err != nil {
			return err
		}
		g, err := readGrant(ctx, tx, actor, op.ID)
		if errors.Is(err, sql.ErrNoRows) {
			return ErrState
		}
		if err != nil {
			return err
		}
		if g.Operation != op || action != "status" && expectedEpoch != g.Epoch {
			return ErrState
		}
		var from, to Phase
		switch action {
		case "status":
			result = g
			return nil
		case "start":
			from, to = Reserved, Started
		case "authorize":
			from = Started
		case "finish":
			from, to = Started, Finished
		case "cancel":
			from, to = Reserved, Canceled
		default:
			return ErrDenied
		}
		if g.Phase == to && (to == Finished || to == Canceled) {
			result = g
			return nil
		}
		if g.Phase != from {
			return ErrState
		}
		epoch, err := authorityEpoch(ctx, tx)
		if err != nil {
			return err
		}
		if g.Epoch != epoch {
			return ErrState
		}
		if to != "" {
			if _, err := tx.ExecContext(ctx, "UPDATE vault_authority_operations SET phase=? WHERE id=? AND actor=?", to, op.ID, actor); err != nil {
				return err
			}
			if to == Finished && (g.Kind == Membership || g.Kind == Removal) {
				if err := advance(ctx, tx); err != nil {
					return err
				}
			}
			g.Phase = to
		}
		result = g
		return nil
	})
	if err != nil {
		return Grant{}, err
	}
	return result, nil
}

func (a *Authority) serve(ctx context.Context, actor, peer string, reader Reader) error {
	if reader != a.reader {
		return ErrDenied
	}
	return state.Transaction(ctx, a.store.DB, func(tx *sql.Tx) error {
		if err := requireMember(ctx, tx, actor); err != nil {
			return err
		}
		if err := requireMember(ctx, tx, peer); err != nil {
			return err
		}
		var changing bool
		err := tx.QueryRowContext(ctx, "SELECT EXISTS(SELECT 1 FROM vault_authority_operations WHERE kind IN ('membership','removal') AND phase IN ('reserved','started'))").Scan(&changing)
		if err == nil && changing {
			return ErrBusy
		}
		return err
	})
}

func validID(s string) bool { return s != "" && len(s) <= 256 }

func readGrant(ctx context.Context, tx *sql.Tx, actor, id string) (Grant, error) {
	g := Grant{Operation: Operation{ID: id}}
	err := tx.QueryRowContext(ctx, "SELECT kind,subject,generation,epoch,phase FROM vault_authority_operations WHERE id=? AND actor=?", id, actor).Scan(&g.Kind, &g.Subject, &g.Generation, &g.Epoch, &g.Phase)
	return g, err
}

func requireMember(ctx context.Context, tx *sql.Tx, id string) error {
	var enrolled bool
	if err := tx.QueryRowContext(ctx, "SELECT EXISTS(SELECT 1 FROM vault_authority_members WHERE id=?)", id).Scan(&enrolled); err != nil {
		return err
	}
	if !enrolled {
		return ErrDenied
	}
	return nil
}

func requireIdle(ctx context.Context, tx *sql.Tx) error {
	var active bool
	if err := tx.QueryRowContext(ctx, "SELECT EXISTS(SELECT 1 FROM vault_authority_operations WHERE phase IN ('reserved','started'))").Scan(&active); err != nil {
		return err
	}
	if active {
		return ErrBusy
	}
	return nil
}

func authorityEpoch(ctx context.Context, tx *sql.Tx) (int64, error) {
	var epoch int64
	err := tx.QueryRowContext(ctx, "SELECT epoch FROM vault_authority").Scan(&epoch)
	return epoch, err
}

func advance(ctx context.Context, tx *sql.Tx) error {
	_, err := tx.ExecContext(ctx, "UPDATE vault_authority SET epoch=epoch+1")
	return err
}

func (a *Authority) verifyRollout(ctx context.Context, actor string, reader Reader, verify func(context.Context, []string, Reader) error) (int64, error) {
	if reader != a.reader {
		return 0, ErrDenied
	}
	if verify == nil {
		return 0, ErrUnavailable
	}
	// An epoch change during proof collection makes the later transition fail.
	var epoch int64
	if err := a.store.Reader.QueryRowContext(ctx, "SELECT epoch FROM vault_authority WHERE EXISTS (SELECT 1 FROM vault_authority_members WHERE id=?)", actor).Scan(&epoch); err != nil {
		if errors.Is(err, sql.ErrNoRows) {
			return 0, ErrDenied
		}
		return 0, err
	}
	rows, err := a.store.Reader.QueryContext(ctx, "SELECT id FROM vault_authority_members ORDER BY id")
	if err != nil {
		return 0, err
	}
	var ids []string
	for rows.Next() {
		var id string
		if err := rows.Scan(&id); err != nil {
			rows.Close()
			return 0, err
		}
		ids = append(ids, id)
	}
	rows.Close()
	if err := rows.Err(); err != nil {
		return 0, err
	}
	if err := verify(ctx, ids, a.reader); err != nil {
		return 0, ErrUnavailable
	}
	return epoch, nil
}
