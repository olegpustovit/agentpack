package omp

import (
	"context"
	"database/sql"
	"encoding/json"
	"errors"
	"net/url"
	"os"
	"path/filepath"
	"time"

	_ "github.com/ncruces/go-sqlite3/driver"

	"github.com/olegpustovit/agentpack/internal/native"
	"github.com/olegpustovit/agentpack/internal/paths"
)

// oauthData is the JSON OMP keeps in auth_credentials.data for an oauth row. Borrowed rows have an
// empty refresh token, so OMP never spends the source agent's; past expires its refresh fails and
// OMP disables the row until the next Borrow writes the source's renewed token.
type oauthData struct {
	Access    string `json:"access"`
	Refresh   string `json:"refresh"`
	Expires   int64  `json:"expires"` // Unix milliseconds
	AccountID string `json:"accountId,omitempty"`
	OrgID     string `json:"orgId,omitempty"`
	Email     string `json:"email,omitempty"`
}

func LocalSignedIn(ctx context.Context) bool {
	dir, err := agentDir()
	if err != nil {
		return false
	}
	path := filepath.Join(dir, "agent.db")
	return !paths.RequiresUserAccess(path) && signedInDB(ctx, path, time.Now())
}

func signedInDB(ctx context.Context, path string, now time.Time) bool {
	db, err := sql.Open("sqlite3", "file:"+url.PathEscape(filepath.ToSlash(path))+"?mode=ro")
	if err != nil {
		return false
	}
	defer db.Close()
	var signedIn bool
	err = db.QueryRowContext(ctx, `SELECT EXISTS(SELECT 1 FROM auth_credentials
		WHERE disabled_cause IS NULL AND CASE WHEN json_valid(data) THEN
			CASE credential_type WHEN 'oauth' THEN coalesce(json_extract(data,'$.access'),'') <> ''
				AND (json_extract(data,'$.expires') > ? OR coalesce(json_extract(data,'$.refresh'),'') <> '')
			WHEN 'api_key' THEN coalesce(json_extract(data,'$.key'),'') <> '' END
		END)`, now.UnixMilli()).Scan(&signedIn)
	return err == nil && signedIn
}

// Borrow signs OMP in to openai-codex from Codex's sign-in and xai-oauth from Grok's, in OMP's
// agent.db. It never touches another provider or a working sign-in of OMP's own.
func Borrow(ctx context.Context, loans native.AgentCredentialLoans) (bool, error) {
	dir, err := agentDir()
	if err != nil {
		return false, err
	}
	return borrowInto(ctx, filepath.Join(dir, "agent.db"), loans, time.Now())
}

func borrowInto(ctx context.Context, path string, loans native.AgentCredentialLoans, now time.Time) (bool, error) {
	borrowed := map[string]oauthData{}
	for lent, provider := range map[string]string{"openai": "openai-codex", "xai": "xai-oauth"} {
		loans.Deliver(lent, func(token native.BorrowedAgentToken) {
			credential := oauthData{Access: token.Access, Expires: token.Expires.UnixMilli(), AccountID: token.AccountID, Email: token.Email}
			if lent == "openai" {
				credential.OrgID = token.AccountID
			}
			borrowed[provider] = credential
		})
	}
	if len(borrowed) == 0 {
		return false, nil
	}
	if _, err := os.Stat(path); errors.Is(err, os.ErrNotExist) {
		return false, nil // OMP has never run here
	}
	db, err := sql.Open("sqlite3", "file:"+url.PathEscape(filepath.ToSlash(path))+"?mode=rw&_pragma=busy_timeout(5000)&_txlock=immediate")
	if err != nil {
		return false, err
	}
	defer db.Close()
	tx, err := db.BeginTx(ctx, nil)
	if err != nil {
		return false, err
	}
	defer tx.Rollback()
	wrote := false
	for provider, credential := range borrowed {
		changed, err := borrowProvider(ctx, tx, provider, credential, now)
		if err != nil {
			return false, err
		}
		wrote = wrote || changed
	}
	if !wrote {
		return false, nil
	}
	// OMP's own triggers bump auth_change_revision, which running OMP processes watch to reload.
	return true, tx.Commit()
}

func borrowProvider(ctx context.Context, tx *sql.Tx, provider string, credential oauthData, now time.Time) (bool, error) {
	rows, err := tx.QueryContext(ctx, "SELECT id, data, disabled_cause IS NOT NULL FROM auth_credentials WHERE provider = ? AND credential_type = 'oauth' ORDER BY id", provider)
	if err != nil {
		return false, err
	}
	defer rows.Close()
	target, current, disabled := int64(0), "", false
	for rows.Next() {
		var id int64
		var data string
		var off bool
		if err := rows.Scan(&id, &data, &off); err != nil {
			return false, err
		}
		var existing oauthData
		json.Unmarshal([]byte(data), &existing)
		if existing.Refresh != "" && !off && existing.Expires > now.UnixMilli() {
			return false, nil // OMP's own working sign-in
		}
		if target == 0 || existing.Refresh == "" {
			target, current, disabled = id, data, off
		}
	}
	if err := rows.Err(); err != nil {
		return false, err
	}
	data, err := json.Marshal(credential)
	if err != nil {
		return false, err
	}
	switch {
	case target == 0:
		_, err = tx.ExecContext(ctx, "INSERT INTO auth_credentials (provider, credential_type, data, created_at, updated_at) VALUES (?, 'oauth', ?, CAST(strftime('%s','now') AS INTEGER), CAST(strftime('%s','now') AS INTEGER))", provider, string(data))
	case current == string(data) && !disabled:
		return false, nil
	default:
		// identity_key is left NULL: OMP derives it from data, as for rows it migrated.
		_, err = tx.ExecContext(ctx, "UPDATE auth_credentials SET data = ?, identity_key = NULL, disabled_cause = NULL, updated_at = CAST(strftime('%s','now') AS INTEGER) WHERE id = ?", string(data), target)
	}
	return err == nil, err
}
