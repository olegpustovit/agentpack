package state

import (
	"bytes"
	"context"
	"crypto/sha256"
	"database/sql"
	"encoding/json"
	"errors"
	"math"
	"time"

	"github.com/olegpustovit/agentpack/internal/native"
)

var ErrMCPLoginChanged = errors.New("MCP credential changed during staged OAuth login")

// SaveLegacyMCPLogin applies the legacy wire cells through the normal replacement transaction.
func (c Credentials) SaveLegacyMCPLogin(ctx context.Context, row MCPCredential, newID string, seal MCPSeal, login native.LegacyOAuthLogin) (string, error) {
	return login(row.CreatedNode, func(client, state string) (string, error) {
		row.Client, row.State = client, state
		return c.SaveMCP(ctx, row, newID, seal)
	})
}

// MCPLoginReceipt is local proof that the sealed row and grant committed together.
type MCPLoginReceipt struct {
	LoginID, Actor, Operation string
	Epoch                     int64
}

// PrepareMCPLogins is called only by explicit Vault provisioning. The table
// is local to the gateway that exchanged the code and stays outside capture.
func (c Credentials) PrepareMCPLogins(ctx context.Context) error {
	_, err := c.s.DB.ExecContext(ctx, `CREATE TABLE IF NOT EXISTS mcp_login_commits (
 credential_id TEXT NOT NULL PRIMARY KEY,
 login_id TEXT NOT NULL UNIQUE,
 actor TEXT NOT NULL,
 operation_id TEXT NOT NULL,
 epoch INTEGER NOT NULL CHECK(epoch>0),
 sealed_hash BLOB NOT NULL CHECK(length(sealed_hash)=32)
)`)
	return err
}

const mcpLoginCandidateSQL = "SELECT " + mcpCredentialSelect + " FROM mcp_credentials WHERE account=? AND kind='oauth' AND match=? AND label=?"

// MCPLoginCandidate returns the exact row a staged login may replace. An
// absent connection is represented by a zero row.
func (c Credentials) MCPLoginCandidate(ctx context.Context, account, match, label string) (MCPCredential, error) {
	row, err := scanMCP(c.s.Reader.QueryRowContext(ctx, mcpLoginCandidateSQL, account, match, label))
	if errors.Is(err, sql.ErrNoRows) {
		return MCPCredential{}, nil
	}
	return row, err
}

// CommitMCPLogin checks the exact pre-exchange row and publishes ciphertext,
// approvals, and the authority receipt in one transaction.
func (c Credentials) CommitMCPLogin(ctx context.Context, expected, next MCPCredential, modules []string, receipt MCPLoginReceipt) error {
	if next.Kind != "oauth" || next.ID == "" || next.Account == "" || next.Client != "" ||
		receipt.LoginID == "" || receipt.Actor == "" || receipt.Actor != next.CreatedNode || receipt.Operation != "mcp-login:"+receipt.LoginID || receipt.Epoch <= 0 {
		return errors.New("invalid staged MCP login commit")
	}
	var after struct {
		mcpRotationCell
		Payload []byte `json:"sealed_payload"`
	}
	if json.Unmarshal([]byte(next.State), &after) != nil || after.Format != 1 || len(after.Payload) == 0 {
		return errors.New("staged MCP login requires ciphertext")
	}
	return Transaction(ctx, c.s.DB, func(tx *sql.Tx) error {
		var enabled bool
		if err := tx.QueryRowContext(ctx, "SELECT EXISTS(SELECT 1 FROM users WHERE email=? AND disabled=0)", next.Account).Scan(&enabled); err != nil {
			return err
		}
		if !enabled {
			return ErrMCPLoginChanged
		}
		current, err := scanMCP(tx.QueryRowContext(ctx, mcpLoginCandidateSQL, next.Account, next.Match, next.Label))
		switch {
		case errors.Is(err, sql.ErrNoRows):
			if expected.ID != "" || after.Generation != 1 || after.Revision != 1 {
				return ErrMCPLoginChanged
			}
			_, err = tx.ExecContext(ctx, "INSERT INTO mcp_credentials("+mcpCredentialColumns+") VALUES(?,?,?,?,?,'',?,?,?)",
				next.ID, next.Match, next.Kind, next.Label, next.Account, next.State, next.CreatedNode, time.Now().UnixMilli())
		case err == nil:
			var before mcpRotationCell
			if current.ID != expected.ID || current.ID != next.ID || !current.Sealed || current.Client != "" || current.State != expected.State ||
				json.Unmarshal([]byte(current.State), &before) != nil || before.Format != after.Format || before.Generation < 1 || before.Generation == math.MaxInt64 ||
				before.Revision == 0 || before.Revision == math.MaxUint64 || after.Generation != before.Generation+1 || after.Revision != before.Revision+1 {
				return ErrMCPLoginChanged
			}
			_, err = tx.ExecContext(ctx, "UPDATE mcp_credentials SET state=? WHERE id=?", next.State, next.ID)
		}
		if err != nil {
			return err
		}
		for _, module := range modules {
			if _, err := tx.ExecContext(ctx, "INSERT OR IGNORE INTO mcp_credential_approvals(credential_id,module,created_at) VALUES(?,?,?)", next.ID, module, time.Now().UnixMilli()); err != nil {
				return err
			}
		}
		digest := sha256.Sum256([]byte(next.State))
		_, err = tx.ExecContext(ctx, `INSERT INTO mcp_login_commits(credential_id,login_id,actor,operation_id,epoch,sealed_hash) VALUES(?,?,?,?,?,?)
 ON CONFLICT(credential_id) DO UPDATE SET login_id=excluded.login_id,actor=excluded.actor,operation_id=excluded.operation_id,epoch=excluded.epoch,sealed_hash=excluded.sealed_hash`,
			next.ID, receipt.LoginID, receipt.Actor, receipt.Operation, receipt.Epoch, digest[:])
		return err
	})
}

// CommittedMCPLogin returns only a receipt on its originating database whose
// sealed cell still matches. Replicated rows cannot supply this proof.
func (c Credentials) CommittedMCPLogin(ctx context.Context, account, loginID string) (MCPCredential, MCPLoginReceipt, error) {
	var row MCPCredential
	receipt := MCPLoginReceipt{LoginID: loginID}
	var hash []byte
	err := c.s.Reader.QueryRowContext(ctx, "SELECT "+mcpCredentialSelect+`,receipt.actor,receipt.operation_id,receipt.epoch,receipt.sealed_hash
 FROM mcp_login_commits receipt JOIN mcp_credentials c ON c.id=receipt.credential_id
 WHERE receipt.login_id=? AND c.account=? AND c.kind='oauth' AND c.client=''`, loginID, account).
		Scan(&row.ID, &row.Match, &row.Kind, &row.Label, &row.Account, &row.Client, &row.State, &row.CreatedNode, &row.CreatedAt, &row.Sealed,
			&receipt.Actor, &receipt.Operation, &receipt.Epoch, &hash)
	if err != nil {
		return MCPCredential{}, MCPLoginReceipt{}, err
	}
	digest := sha256.Sum256([]byte(row.State))
	if !row.Sealed || !bytes.Equal(hash, digest[:]) {
		return MCPCredential{}, MCPLoginReceipt{}, sql.ErrNoRows
	}
	return row, receipt, nil
}
