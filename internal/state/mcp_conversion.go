package state

import (
	"context"
	"crypto/sha256"
	"database/sql"
	"encoding/json"
	"errors"
)

var ErrMCPConversionChanged = errors.New("MCP credential changed during conversion")

type MCPLegacySnapshot struct {
	Row    MCPCredential
	Digest [32]byte
}

// MCPLegacy reads the row and its replication conflict positions from one snapshot.
func (c Credentials) MCPLegacy(ctx context.Context, id string) (MCPLegacySnapshot, error) {
	return readMCPLegacy(ctx, c.s.Reader, id)
}

func readMCPLegacy(ctx context.Context, db interface {
	QueryRowContext(context.Context, string, ...any) *sql.Row
}, id string) (MCPLegacySnapshot, error) {
	var snapshot MCPLegacySnapshot
	row := &snapshot.Row
	// Field versions are local log positions and differ across relays.
	var positions string
	err := db.QueryRowContext(ctx, `SELECT `+mcpCredentialSelect+`,
 (SELECT json_group_array(json_array("column",hlc,hex(node),hex(origin),revision,deleted) ORDER BY "column")
 FROM field_clock WHERE "table"='mcp_credentials' AND pk=CAST(json_array(?) AS BLOB))
 FROM mcp_credentials WHERE id=? AND kind='oauth'`, id, id).Scan(&row.ID, &row.Match, &row.Kind, &row.Label, &row.Account, &row.Client, &row.State, &row.CreatedNode, &row.CreatedAt, &row.Sealed, &positions)
	if err != nil {
		return snapshot, err
	}
	data, err := json.Marshal([]any{[]byte(row.ID), []byte(row.Match), []byte(row.Kind), []byte(row.Label), []byte(row.Account), []byte(row.Client), []byte(row.State), []byte(row.CreatedNode), row.CreatedAt, row.Sealed, positions})
	if err != nil {
		return snapshot, err
	}
	defer clear(data)
	snapshot.Digest = sha256.Sum256(data)
	return snapshot, nil
}

// ConvertMCPLegacy replaces the exact peer-verified legacy cell in one write transaction.
func (c Credentials) ConvertMCPLegacy(ctx context.Context, id, account string, expected [32]byte, sealed string) error {
	return Transaction(ctx, c.s.DB, func(tx *sql.Tx) error {
		snapshot, err := readMCPLegacy(ctx, tx, id)
		if errors.Is(err, sql.ErrNoRows) || err == nil && (snapshot.Row.Account != account || snapshot.Row.Sealed || snapshot.Digest != expected) {
			return ErrMCPConversionChanged
		}
		if err != nil {
			return err
		}
		var before, after mcpRotationCell
		if json.Unmarshal([]byte(snapshot.Row.State), &before) != nil || json.Unmarshal([]byte(sealed), &after) != nil || before.Generation <= 0 || before.Generation != after.Generation || after.Format <= 0 || after.Revision != 1 {
			return ErrMCPConversionChanged
		}
		return mcpRotationOne(tx.ExecContext(ctx, "UPDATE mcp_credentials SET client='',state=? WHERE id=?", sealed, id))
	})
}
