package state

import (
	"context"
	"database/sql"
	"errors"
	"time"

	"github.com/olegpustovit/agentpack/internal/native"
)

// Credentials owns the replicated sign-ins: MCP connections with their plugin approvals, agent
// sign-in files, and the local record of which agent sign-in this machine installed.
type Credentials struct {
	s        *Store
	gitCodec GitIdentityCodec
}

func (s *Store) Credentials() Credentials { return Credentials{s: s} }

// MCPCredential is one stored connection. Client and State are JSON owned by the gateway; the
// repository reads the format marker, conflict generation, and listing metadata.
type MCPCredential struct {
	ID, Match, Kind, Label, Account, Client, State, CreatedNode string
	CreatedAt                                                   int64
	Plugins                                                     []string
	Sealed                                                      bool
}

const mcpCredentialColumns = "id,match,kind,label,account,client,state,created_node,created_at"

// A marker with an invalid value still belongs to the sealed representation.
const mcpStateSealed = "CASE WHEN json_valid(state) THEN json_type(state,'$.seal_format') IS NOT NULL ELSE 0 END"
const mcpCredentialSelect = mcpCredentialColumns + "," + mcpStateSealed

func scanMCP(row interface{ Scan(...any) error }) (MCPCredential, error) {
	var c MCPCredential
	err := row.Scan(&c.ID, &c.Match, &c.Kind, &c.Label, &c.Account, &c.Client, &c.State, &c.CreatedNode, &c.CreatedAt, &c.Sealed)
	return c, err
}

func (c Credentials) queryMCP(ctx context.Context, columns, where, arg string) ([]MCPCredential, error) {
	return scanMCPRows(c.s.Reader.QueryContext(ctx, "SELECT "+columns+" FROM mcp_credentials WHERE "+where+" ORDER BY created_at,id", arg))
}

func scanMCPRows(rows *sql.Rows, err error) ([]MCPCredential, error) {
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	var result []MCPCredential
	for rows.Next() {
		credential, err := scanMCP(rows)
		if err != nil {
			return nil, err
		}
		result = append(result, credential)
	}
	return result, rows.Err()
}

// MCP returns one connection without its approvals, or sql.ErrNoRows.
func (c Credentials) MCP(ctx context.Context, id string) (MCPCredential, error) {
	return scanMCP(c.s.Reader.QueryRowContext(ctx, "SELECT "+mcpCredentialSelect+" FROM mcp_credentials WHERE id=?", id))
}

// MCPOfKind lists every account's connections of one kind, without approvals.
func (c Credentials) MCPOfKind(ctx context.Context, kind string) ([]MCPCredential, error) {
	return c.queryMCP(ctx, mcpCredentialSelect, "kind=?", kind)
}

// MCPForAccount lists an account's connections with the plugins approved for each.
func (c Credentials) MCPForAccount(ctx context.Context, account string) ([]MCPCredential, error) {
	return c.mcpForAccount(ctx, mcpCredentialSelect, account)
}

// MCPMetadataForAccount projects only the public fields, even for legacy rows.
// Client and sealed payload bytes never leave SQLite on this read path.
func (c Credentials) MCPMetadataForAccount(ctx context.Context, account string) ([]MCPCredential, error) {
	const columns = `id,match,kind,label,account,'',json_object(
 'status',json_extract(state,'$.status'),
 'issuer',CASE WHEN (` + mcpStateSealed + `) THEN json_extract(state,'$.issuer')
   ELSE json_extract(nullif(client,''),'$.issuer') END,
 'expires_at',CASE WHEN (` + mcpStateSealed + `) THEN json_extract(state,'$.expires_at')
   ELSE json_extract(state,'$.token.expiry') END,
 'names',json(CASE WHEN (` + mcpStateSealed + `) THEN coalesce(json_extract(state,'$.names'),'[]')
   ELSE (SELECT json_group_array(key) FROM (
     SELECT key FROM json_each(state,'$.headers') UNION ALL SELECT key FROM json_each(state,'$.env')
   )) END)
),created_node,created_at,` + mcpStateSealed
	return c.mcpForAccount(ctx, columns, account)
}

func (c Credentials) mcpForAccount(ctx context.Context, columns, account string) ([]MCPCredential, error) {
	credentials, err := c.queryMCP(ctx, columns, "account=?", account)
	if err != nil {
		return nil, err
	}
	rows, err := c.s.Reader.QueryContext(ctx, "SELECT a.credential_id,a.module FROM mcp_credential_approvals a JOIN mcp_credentials c ON c.id=a.credential_id WHERE c.account=? ORDER BY a.module", account)
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	for rows.Next() {
		var id, module string
		if err := rows.Scan(&id, &module); err != nil {
			return nil, err
		}
		for i := range credentials {
			if credentials[i].ID == id {
				credentials[i].Plugins = append(credentials[i].Plugins, module)
				break
			}
		}
	}
	return credentials, rows.Err()
}

// MCPSeal builds the opaque state cell while row identity and generation are
// fixed by the write transaction. An empty next.Client denotes a state-only
// update, which must keep the previous sealed OAuth client.
type MCPSeal func(previous, next MCPCredential) (string, error)

var errMCPSealUnavailable = errors.New("sealed MCP credential cannot be written without a mesh write fence")

// SetMCPState replaces a connection's state. When generation is not nil, a stored state with a
// higher generation (a newer login) wins and the call changes nothing. It reports whether a row changed.
func (c Credentials) SetMCPState(ctx context.Context, id, state string, generation *int64, seal MCPSeal) (bool, error) {
	query, args := "SELECT "+mcpCredentialSelect+" FROM mcp_credentials WHERE id=?", []any{id}
	if generation != nil {
		query += " AND coalesce(json_extract(state,'$.generation'),0)<=?"
		args = append(args, *generation)
	}
	changed := false
	err := Transaction(ctx, c.s.DB, func(tx *sql.Tx) error {
		row, err := scanMCP(tx.QueryRowContext(ctx, query, args...))
		if errors.Is(err, sql.ErrNoRows) {
			return nil
		}
		if err != nil {
			return err
		}
		if row.Sealed {
			if seal == nil {
				return errMCPSealUnavailable
			}
			state, err = seal(row, MCPCredential{ID: id, Account: row.Account, State: state})
			if err != nil {
				return err
			}
		}
		_, err = tx.ExecContext(ctx, "UPDATE mcp_credentials SET state=? WHERE id=?", state, id)
		changed = err == nil
		return err
	})
	return changed && err == nil, err
}

// SaveMCP inserts a connection under newID, or replaces the client and state of the one with the
// same account, kind, URL and label in place so its ID (and staging) stays put. A replacement's
// generation always rises above the stored one. It returns the ID used.
func (c Credentials) SaveMCP(ctx context.Context, credential MCPCredential, newID string, seal MCPSeal) (string, error) {
	err := Transaction(ctx, c.s.DB, func(tx *sql.Tx) error {
		row, err := scanMCP(tx.QueryRowContext(ctx, "SELECT "+mcpCredentialSelect+" FROM mcp_credentials WHERE account=? AND kind=? AND match=? AND label=?", credential.Account, credential.Kind, credential.Match, credential.Label))
		if errors.Is(err, sql.ErrNoRows) {
			credential.ID = newID
			if seal != nil {
				credential.State, err = seal(MCPCredential{}, credential)
				if err != nil {
					return err
				}
				credential.Client = ""
			}
			_, err = tx.ExecContext(ctx, "INSERT INTO mcp_credentials("+mcpCredentialColumns+") VALUES (?,?,?,?,?,?,?,?,?)",
				credential.ID, credential.Match, credential.Kind, credential.Label, credential.Account, credential.Client, credential.State, credential.CreatedNode, time.Now().UnixMilli())
			return err
		}
		if err != nil {
			return err
		}
		credential.ID = row.ID
		if !row.Sealed {
			_, err := tx.ExecContext(ctx, `UPDATE mcp_credentials SET client=?1,state=CASE
 WHEN json_valid(state) AND coalesce(json_extract(state,'$.generation'),0)>=coalesce(json_extract(?2,'$.generation'),0)
 THEN json_set(?2,'$.generation',coalesce(json_extract(state,'$.generation'),0)+1) ELSE ?2 END WHERE id=?3`,
				credential.Client, credential.State, credential.ID)
			return err
		}
		if seal == nil {
			return errMCPSealUnavailable
		}
		sealed, err := seal(row, credential)
		if err != nil {
			return err
		}
		_, err = tx.ExecContext(ctx, "UPDATE mcp_credentials SET state=? WHERE id=?", sealed, row.ID)
		return err
	})
	return credential.ID, err
}

// DeleteMCP removes an owned connection and its approvals. Static removal reads
// only the kind. The OAuth callback can prepare revocation for the exact row
// being deleted, but must defer provider calls until after commit.
func (c Credentials) DeleteMCP(ctx context.Context, account, id string, beforeOAuthDelete func(MCPCredential) error) error {
	return Transaction(ctx, c.s.DB, func(tx *sql.Tx) error {
		var kind string
		if err := tx.QueryRowContext(ctx, "SELECT kind FROM mcp_credentials WHERE id=? AND account=?", id, account).Scan(&kind); err != nil {
			return err
		}
		if kind == "oauth" {
			if beforeOAuthDelete == nil {
				return errors.New("OAuth credential deletion requires a revocation decision")
			}
			credential, err := scanMCP(tx.QueryRowContext(ctx, "SELECT "+mcpCredentialSelect+" FROM mcp_credentials WHERE id=? AND account=?", id, account))
			if err != nil {
				return err
			}
			if err := beforeOAuthDelete(credential); err != nil {
				return err
			}
		}
		if _, err := tx.ExecContext(ctx, "DELETE FROM mcp_credential_approvals WHERE credential_id=?", id); err != nil {
			return err
		}
		var removed string
		return tx.QueryRowContext(ctx, "DELETE FROM mcp_credentials WHERE id=? AND account=? RETURNING id", id, account).Scan(&removed)
	})
}

// SignOutMCPOAuth clears the account's token sets in one transaction. It releases
// provider operations only after the exact rows they came from have committed.
func (c Credentials) SignOutMCPOAuth(ctx context.Context, account, node string, seal func(MCPCredential) (native.OAuthSignOut, error)) (int, []native.OAuthRevocation, error) {
	var count int
	var revocations []native.OAuthRevocation
	err := Transaction(ctx, c.s.DB, func(tx *sql.Tx) error {
		rows, err := scanMCPRows(tx.QueryContext(ctx, "SELECT "+mcpCredentialSelect+" FROM mcp_credentials WHERE account=? AND kind='oauth' ORDER BY created_at,id", account))
		if err != nil {
			return err
		}
		for _, row := range rows {
			var next native.OAuthSignOut
			if row.Sealed {
				if seal == nil {
					return errMCPSealUnavailable
				}
				next, err = seal(row)
			} else {
				next, err = native.PrepareLegacyOAuthSignOut(row.Client, row.State, node)
			}
			if err != nil {
				return err
			}
			if len(next.State) == 0 {
				continue
			}
			var updated string
			if err := tx.QueryRowContext(ctx, "UPDATE mcp_credentials SET state=? WHERE id=? AND account=? RETURNING id", string(next.State), row.ID, account).Scan(&updated); err != nil {
				return err
			}
			count++
			if next.Revoke != nil {
				revocations = append(revocations, next.Revoke)
			}
		}
		return nil
	})
	if err != nil {
		return 0, nil, err
	}
	return count, revocations, nil
}

// SetMCPApproval checks ownership and updates the approval in the same transaction.
// Approval mutations need no credential client or payload.
func (c Credentials) SetMCPApproval(ctx context.Context, account, id, module string, approved bool) error {
	return Transaction(ctx, c.s.DB, func(tx *sql.Tx) error {
		var found int
		if err := tx.QueryRowContext(ctx, "SELECT 1 FROM mcp_credentials WHERE id=? AND account=?", id, account).Scan(&found); err != nil {
			return err
		}
		if approved {
			_, err := tx.ExecContext(ctx, "INSERT OR IGNORE INTO mcp_credential_approvals(credential_id,module,created_at) VALUES (?,?,?)", id, module, time.Now().UnixMilli())
			return err
		}
		_, err := tx.ExecContext(ctx, "DELETE FROM mcp_credential_approvals WHERE credential_id=? AND module=?", id, module)
		return err
	})
}

const agentValueSealed = "CASE WHEN json_valid(value) THEN json_type(value,'$.seal_format') IS NOT NULL ELSE 0 END"

// Agent returns the shared sign-in record for key, or nil when none was published.
// A metadata read projects the sealed cell without its ciphertext. Legacy callers
// still need the old file bytes to calculate harness-specific expiry.
func (c Credentials) Agent(ctx context.Context, key string, metadataOnly bool) (value []byte, sealed bool, err error) {
	column := "value"
	if metadataOnly {
		column = `CASE WHEN (` + agentValueSealed + `) THEN json_object(
 'seal_format',value->'$.seal_format','seal_revision',value->'$.seal_revision','rev',value->'$.rev',
 'modified',value->'$.modified','node',value->'$.node','signed_in',value->'$.signed_in',
 'expires_at',value->'$.expires_at') ELSE value END`
	}
	var encoded string
	err = c.s.Reader.QueryRowContext(ctx, "SELECT "+column+","+agentValueSealed+" FROM agent_credentials WHERE key=?", key).Scan(&encoded, &sealed)
	if errors.Is(err, sql.ErrNoRows) {
		return nil, false, nil
	}
	return []byte(encoded), sealed, err
}

// LoadAgentSignIn passes legacy wire cells directly to Secrets and delegates
// sealed cells to the caller's mesh key reader.
func (c Credentials) LoadAgentSignIn(ctx context.Context, key string, open func([]byte) (native.AgentSignIn, error)) (native.AgentSignIn, bool, error) {
	value, sealed, err := c.Agent(ctx, key, false)
	if err != nil || value == nil {
		return native.AgentSignIn{}, sealed, err
	}
	if sealed {
		signIn, err := open(value)
		return signIn, true, err
	}
	defer clear(value)
	signIn, err := native.DecodeAgentSignIn(value)
	return signIn, false, err
}

// PublishAgentSignIn preserves the representation once a sign-in key exists. The
// sealer runs in the write transaction with the previous sealed value, if any.
func (c Credentials) PublishAgentSignIn(ctx context.Context, key string, signIn native.AgentSignIn, seal func(previous []byte) ([]byte, error)) error {
	return Transaction(ctx, c.s.DB, func(tx *sql.Tx) error {
		var previous []byte
		var sealed bool
		err := tx.QueryRowContext(ctx, "SELECT value,"+agentValueSealed+" FROM agent_credentials WHERE key=?", key).Scan(&previous, &sealed)
		if err != nil && !errors.Is(err, sql.ErrNoRows) {
			return err
		}
		defer clear(previous)
		write := func(value []byte) error {
			_, err := tx.ExecContext(ctx, "INSERT INTO agent_credentials(key,value) VALUES (?,?) ON CONFLICT(key) DO UPDATE SET value=excluded.value", key, string(value))
			return err
		}
		if sealed || errors.Is(err, sql.ErrNoRows) && seal != nil {
			if seal == nil {
				return errors.New("sealed agent sign-in requires a mesh write fence")
			}
			value, err := seal(previous)
			if err != nil {
				return err
			}
			return write(value)
		}
		return signIn.WriteLegacy(write)
	})
}

// AgentInstall is this machine's record of the sign-in file it holds for key (never replicated).
func (c Credentials) AgentInstall(ctx context.Context, key string) (hash []byte, rev int64, ok bool, err error) {
	err = c.s.Reader.QueryRowContext(ctx, "SELECT hash,rev FROM agent_credential_installs WHERE key=?", key).Scan(&hash, &rev)
	if errors.Is(err, sql.ErrNoRows) {
		return nil, 0, false, nil
	}
	return hash, rev, err == nil, err
}

func (c Credentials) RecordAgentInstall(ctx context.Context, key string, hash []byte, rev int64) error {
	_, err := c.s.DB.ExecContext(ctx, "INSERT INTO agent_credential_installs(key,hash,rev) VALUES (?,?,?) ON CONFLICT(key) DO UPDATE SET hash=excluded.hash,rev=excluded.rev", key, hash, rev)
	return err
}
