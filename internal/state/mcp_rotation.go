package state

import (
	"bytes"
	"context"
	"crypto/rand"
	"crypto/sha256"
	"database/sql"
	"encoding/json"
	"errors"
	"math"
)

var ErrMCPRotationConflict = errors.New("MCP rotation reservation is unavailable or has changed phase")
var ErrMCPRotationCredentialChanged = errors.New("MCP rotation requires the expected sealed OAuth credential generation")

// MCPRotation records a local operation. Dispatched means the provider outcome
// must be treated as unknown until the credential commit succeeds.
type MCPRotation struct {
	CredentialID, OperationID   string
	Generation, MembershipEpoch int64
	Dispatched                  bool
}

// PrepareMCPRotations explicitly creates the local journal and receipt tables.
// Ordinary startup leaves them untouched. Both stay outside capture policy.
func (c Credentials) PrepareMCPRotations(ctx context.Context) error {
	_, err := c.s.DB.ExecContext(ctx, `CREATE TABLE IF NOT EXISTS mcp_rotation_reservations (
 credential_id TEXT NOT NULL PRIMARY KEY,
 operation_id TEXT NOT NULL,
 generation INTEGER NOT NULL CHECK (generation>0),
 membership_epoch INTEGER NOT NULL CHECK (membership_epoch>0),
 dispatched INTEGER NOT NULL DEFAULT 0 CHECK (dispatched IN (0,1))
);
CREATE TABLE IF NOT EXISTS mcp_rotation_commits (
 credential_id TEXT NOT NULL PRIMARY KEY,
 operation_id TEXT NOT NULL,
 generation INTEGER NOT NULL,
 membership_epoch INTEGER NOT NULL,
 sealed_hash BLOB NOT NULL CHECK(length(sealed_hash)=32)
)`)
	return err
}

func (c Credentials) MCPRotation(ctx context.Context, id string) (MCPRotation, error) {
	r := MCPRotation{CredentialID: id}
	err := c.s.Reader.QueryRowContext(ctx, "SELECT operation_id,generation,membership_epoch,dispatched FROM mcp_rotation_reservations WHERE credential_id=?", id).Scan(&r.OperationID, &r.Generation, &r.MembershipEpoch, &r.Dispatched)
	return r, err
}

// ReserveMCPRotation records the epoch supplied by the caller. A future
// distributed authority must validate and hold that epoch around this API.
func (c Credentials) ReserveMCPRotation(ctx context.Context, id string, generation, epoch int64) (MCPRotation, error) {
	return c.ReserveMCPRotationForOperation(ctx, id, generation, epoch, rand.Text())
}

// ReserveMCPRotationForOperation records the durable authority operation ID so
// an unresolved dispatch can be matched on both sides after restart.
func (c Credentials) ReserveMCPRotationForOperation(ctx context.Context, id string, generation, epoch int64, operation string) (MCPRotation, error) {
	if id == "" || operation == "" || len(operation) > 256 || generation <= 0 || generation == math.MaxInt64 || epoch <= 0 {
		return MCPRotation{}, errors.New("invalid MCP rotation reservation")
	}
	r := MCPRotation{CredentialID: id, OperationID: operation, Generation: generation, MembershipEpoch: epoch}
	err := Transaction(ctx, c.s.DB, func(tx *sql.Tx) error {
		_, cell, err := readMCPRotationCredential(ctx, tx, id)
		if err != nil {
			return err
		}
		if cell.Generation != generation {
			return ErrMCPRotationCredentialChanged
		}
		return mcpRotationOne(tx.ExecContext(ctx, `INSERT INTO mcp_rotation_reservations(credential_id,operation_id,generation,membership_epoch) VALUES (?,?,?,?)
 ON CONFLICT(credential_id) DO NOTHING`, id, r.OperationID, generation, epoch))
	})
	if err != nil {
		return MCPRotation{}, err
	}
	return r, nil
}

const rotationMatch = "credential_id=? AND operation_id=? AND generation=? AND membership_epoch=?"

// DispatchMCPRotation durably records possible provider contact before a call
// can be made. Only the caller whose transition commits may dispatch.
func (c Credentials) DispatchMCPRotation(ctx context.Context, r MCPRotation) error {
	return Transaction(ctx, c.s.DB, func(tx *sql.Tx) error {
		if err := mcpRotationOne(tx.ExecContext(ctx, "UPDATE mcp_rotation_reservations SET dispatched=1 WHERE "+rotationMatch+" AND dispatched=0", r.CredentialID, r.OperationID, r.Generation, r.MembershipEpoch)); err != nil {
			return err
		}
		_, cell, err := readMCPRotationCredential(ctx, tx, r.CredentialID)
		if err != nil {
			return err
		}
		if cell.Generation != r.Generation {
			return ErrMCPRotationCredentialChanged
		}
		return nil
	})
}

// CancelMCPRotation releases a reservation only before dispatch. Recovery after
// a crash can cancel a reserved operation by the same compare-and-delete.
func (c Credentials) CancelMCPRotation(ctx context.Context, r MCPRotation) error {
	return mcpRotationOne(c.s.DB.ExecContext(ctx, "DELETE FROM mcp_rotation_reservations WHERE "+rotationMatch+" AND dispatched=0", r.CredentialID, r.OperationID, r.Generation, r.MembershipEpoch))
}

// CommitMCPRotation publishes an authenticated result for this operation. The
// caller must have obtained it from the provider or verified provider recovery.
func (c Credentials) CommitMCPRotation(ctx context.Context, r MCPRotation, state string, seal MCPSeal) error {
	return c.finishMCPRotation(ctx, r, MCPCredential{State: state}, seal)
}

// SupersedeMCPRotation resolves an unknown outcome with a verified new login.
// The caller must fence any earlier provider request before using this path.
func (c Credentials) SupersedeMCPRotation(ctx context.Context, r MCPRotation, client, state string, seal MCPSeal) error {
	if client == "" {
		return errors.New("MCP rotation recovery requires a new login")
	}
	return c.finishMCPRotation(ctx, r, MCPCredential{Client: client, State: state}, seal)
}

func (c Credentials) finishMCPRotation(ctx context.Context, r MCPRotation, next MCPCredential, seal MCPSeal) error {
	if seal == nil {
		return errMCPSealUnavailable
	}
	return Transaction(ctx, c.s.DB, func(tx *sql.Tx) error {
		if err := mcpRotationOne(tx.ExecContext(ctx, "DELETE FROM mcp_rotation_reservations WHERE "+rotationMatch+" AND dispatched=1", r.CredentialID, r.OperationID, r.Generation, r.MembershipEpoch)); err != nil {
			return err
		}
		previous, before, err := readMCPRotationCredential(ctx, tx, r.CredentialID)
		if err != nil {
			return err
		}
		if before.Generation < r.Generation || before.Generation == math.MaxInt64 || next.Client == "" && before.Generation != r.Generation {
			return ErrMCPRotationCredentialChanged
		}
		next.ID, next.Account = previous.ID, previous.Account
		body, err := seal(previous, next)
		if err != nil {
			return err
		}
		var after mcpRotationCell
		if json.Unmarshal([]byte(body), &after) != nil || after.Generation != before.Generation+1 || after.Format != before.Format || after.Revision <= before.Revision {
			return errors.New("MCP rotation did not produce the next sealed generation")
		}
		if err := mcpRotationOne(tx.ExecContext(ctx, "UPDATE mcp_credentials SET state=? WHERE id=?", body, next.ID)); err != nil {
			return err
		}
		digest := sha256.Sum256([]byte(body))
		return mcpRotationOne(tx.ExecContext(ctx, "INSERT INTO mcp_rotation_commits(credential_id,operation_id,generation,membership_epoch,sealed_hash) VALUES(?,?,?,?,?) ON CONFLICT(credential_id) DO UPDATE SET operation_id=excluded.operation_id,generation=excluded.generation,membership_epoch=excluded.membership_epoch,sealed_hash=excluded.sealed_hash", r.CredentialID, r.OperationID, r.Generation, r.MembershipEpoch, digest[:]))
	})
}

// CommittedMCPRotation finds local proof of publication with no newer local reservation.
// A replicated credential, a lost provider response, and an altered cell supply no proof.
func (c Credentials) CommittedMCPRotation(ctx context.Context, account, id string) (MCPRotation, error) {
	r := MCPRotation{CredentialID: id, Dispatched: true}
	var cell string
	var digest []byte
	err := c.s.Reader.QueryRowContext(ctx, `SELECT receipt.operation_id,receipt.generation,receipt.membership_epoch,receipt.sealed_hash,c.state
 FROM mcp_rotation_commits receipt JOIN mcp_credentials c ON c.id=receipt.credential_id
 WHERE c.id=? AND c.account=? AND c.client='' AND NOT EXISTS
 (SELECT 1 FROM mcp_rotation_reservations pending WHERE pending.credential_id=c.id)`, id, account).Scan(&r.OperationID, &r.Generation, &r.MembershipEpoch, &digest, &cell)
	if err != nil {
		return MCPRotation{}, err
	}
	current := sha256.Sum256([]byte(cell))
	if !bytes.Equal(current[:], digest) {
		return MCPRotation{}, sql.ErrNoRows
	}
	return r, nil
}

type mcpRotationCell struct {
	Generation int64  `json:"generation"`
	Format     int    `json:"seal_format"`
	Revision   uint64 `json:"seal_revision"`
}

func readMCPRotationCredential(ctx context.Context, tx *sql.Tx, id string) (MCPCredential, mcpRotationCell, error) {
	row, err := scanMCP(tx.QueryRowContext(ctx, "SELECT "+mcpCredentialSelect+" FROM mcp_credentials WHERE id=? AND kind='oauth'", id))
	var cell mcpRotationCell
	if err != nil && !errors.Is(err, sql.ErrNoRows) {
		return row, cell, err
	}
	if !row.Sealed || row.Client != "" || json.Unmarshal([]byte(row.State), &cell) != nil || cell.Generation <= 0 || cell.Format <= 0 || cell.Revision == 0 {
		return row, cell, ErrMCPRotationCredentialChanged
	}
	return row, cell, nil
}

func mcpRotationOne(result sql.Result, err error) error {
	if err != nil {
		return err
	}
	count, err := result.RowsAffected()
	if err == nil && count != 1 {
		return ErrMCPRotationConflict
	}
	return err
}
