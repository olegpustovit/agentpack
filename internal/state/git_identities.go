package state

import (
	"context"
	"database/sql"
	"encoding/json"
	"errors"
)

// GitIdentity is an account's Git author and sign-in. Its secret is one renewed replication cell.
type GitIdentity struct {
	ID, Account, Label, Name, Email, CreatedNode string
	CreatedAt                                    int64
	Secret                                       GitIdentitySecret `json:"-"`
}

type GitIdentitySecret struct {
	SSHPrivate       string   `json:"ssh_private,omitempty"`
	SSHPublic        string   `json:"ssh_public,omitempty"`
	GHToken          string   `json:"gh_token,omitempty"`
	GHLogin          string   `json:"gh_login,omitempty"`
	GHVerifiedEmails []string `json:"gh_verified_emails,omitempty"`
	GHNoreply        string   `json:"gh_noreply,omitempty"`
	GHScopes         []string `json:"gh_scopes,omitempty"`
	GHSSHAliases     []string `json:"gh_ssh_aliases,omitempty"`
	KeyOnGitHub      bool     `json:"key_on_github,omitempty"`
	Generation       int64    `json:"generation"`
}

// GitIdentityOption is the account's selection metadata for chat tools.
type GitIdentityOption struct {
	ID    string `json:"id"`
	Label string `json:"label"`
	Email string `json:"email"`
}

type GitIdentityBinding struct {
	Scope      string `json:"scope"`
	Target     string `json:"target"`
	NodeID     string `json:"node_id,omitempty"`
	IdentityID string `json:"identity"`
}

const gitIdentityColumns = "id,account,label,name,email,created_node,created_at,secret"

func scanGitIdentity(row interface{ Scan(...any) error }) (GitIdentity, error) {
	var identity GitIdentity
	var secret string
	err := row.Scan(&identity.ID, &identity.Account, &identity.Label, &identity.Name, &identity.Email, &identity.CreatedNode, &identity.CreatedAt, &secret)
	if err == nil && json.Unmarshal([]byte(secret), &identity.Secret) != nil {
		err = errors.New("unreadable git identity secret")
	}
	return identity, err
}

func (c Credentials) GitIdentity(ctx context.Context, account, id string) (GitIdentity, error) {
	return scanGitIdentity(c.s.Reader.QueryRowContext(ctx, "SELECT "+gitIdentityColumns+" FROM git_identities WHERE account=? AND id=?", account, id))
}

func (c Credentials) GitIdentities(ctx context.Context, account string) ([]GitIdentity, error) {
	rows, err := c.s.Reader.QueryContext(ctx, "SELECT "+gitIdentityColumns+" FROM git_identities WHERE account=? ORDER BY created_at,id", account)
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	result := []GitIdentity{}
	for rows.Next() {
		identity, err := scanGitIdentity(rows)
		if err != nil {
			return nil, err
		}
		result = append(result, identity)
	}
	return result, rows.Err()
}

// GitIdentityOptions reads selection metadata without loading credential material.
func (c Credentials) GitIdentityOptions(ctx context.Context, account string) ([]GitIdentityOption, error) {
	rows, err := c.s.Reader.QueryContext(ctx, `SELECT id,label,email FROM git_identities WHERE account=?1
		AND EXISTS(SELECT 1 FROM users WHERE email=?1 AND disabled=0) ORDER BY created_at,id`, account)
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	options := []GitIdentityOption{}
	for rows.Next() {
		var option GitIdentityOption
		if err := rows.Scan(&option.ID, &option.Label, &option.Email); err != nil {
			return nil, err
		}
		options = append(options, option)
	}
	return options, rows.Err()
}

// GitHubIdentityInfo is safe to return to an account's agent and MCP client.
type GitHubIdentityInfo struct {
	ID     string   `json:"id"`
	Label  string   `json:"label"`
	Login  string   `json:"login"`
	Scopes []string `json:"scopes,omitempty"`
}

func (c Credentials) ConnectedGitHubIdentities(ctx context.Context, account string) ([]GitHubIdentityInfo, error) {
	rows, err := c.s.Reader.QueryContext(ctx, `SELECT id,label,coalesce(secret->>'gh_login',''),coalesce(secret->'gh_scopes','[]')
		FROM git_identities WHERE account=?1 AND coalesce(secret->>'gh_token','')<>''
		AND EXISTS(SELECT 1 FROM users WHERE email=?1 AND disabled=0) ORDER BY created_at,id`, account)
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	infos := []GitHubIdentityInfo{}
	for rows.Next() {
		var info GitHubIdentityInfo
		var scopes string
		if err := rows.Scan(&info.ID, &info.Label, &info.Login, &scopes); err != nil {
			return nil, err
		}
		if json.Unmarshal([]byte(scopes), &info.Scopes) != nil {
			return nil, errors.New("unreadable GitHub identity scopes")
		}
		infos = append(infos, info)
	}
	return infos, rows.Err()
}

func (c Credentials) InsertGitIdentity(ctx context.Context, identity GitIdentity) error {
	return insertGitIdentity(ctx, c.s.DB, identity)
}

func insertGitIdentity(ctx context.Context, db interface {
	ExecContext(context.Context, string, ...any) (sql.Result, error)
}, identity GitIdentity) error {
	secret, err := json.Marshal(identity.Secret)
	if err != nil {
		return err
	}
	_, err = db.ExecContext(ctx, "INSERT INTO git_identities("+gitIdentityColumns+") VALUES (?,?,?,?,?,?,?,?)",
		identity.ID, identity.Account, identity.Label, identity.Name, identity.Email, identity.CreatedNode, identity.CreatedAt, string(secret))
	return err
}

// ImportGitIdentities commits a machine import and its optional default together.
func (c Credentials) ImportGitIdentities(ctx context.Context, identities []GitIdentity, defaultEmail string) error {
	return Transaction(ctx, c.s.DB, func(tx *sql.Tx) error {
		for _, identity := range identities {
			var existing string
			err := tx.QueryRowContext(ctx, "SELECT id FROM git_identities WHERE account=? AND lower(email)=lower(?) ORDER BY created_at,id LIMIT 1", identity.Account, identity.Email).Scan(&existing)
			switch {
			case errors.Is(err, sql.ErrNoRows):
				if err := insertGitIdentity(ctx, tx, identity); err != nil {
					return err
				}
			case err != nil:
				return err
			default:
				identity.ID = existing
			}
			if identity.Email == defaultEmail {
				if _, err := tx.ExecContext(ctx, `INSERT INTO git_identity_defaults(account,identity_id) VALUES (?,?)
					ON CONFLICT(account) DO UPDATE SET identity_id=excluded.identity_id`, identity.Account, identity.ID); err != nil {
					return err
				}
			}
		}
		return nil
	})
}

// UpdateGitIdentity changes the supplied metadata fields without overwriting concurrent edits to other fields.
func (c Credentials) UpdateGitIdentity(ctx context.Context, account, id string, label, name, email *string) error {
	var saved string
	return c.s.DB.QueryRowContext(ctx, `UPDATE git_identities SET label=coalesce(?,label),name=coalesce(?,name),email=coalesce(?,email)
		WHERE account=? AND id=? RETURNING id`, label, name, email, account, id).Scan(&saved)
}

// UpdateGitIdentitySecret applies a local edit to the current secret and advances its generation.
func (c Credentials) UpdateGitIdentitySecret(ctx context.Context, account, id string, edit func(*GitIdentitySecret) error) error {
	return Transaction(ctx, c.s.DB, func(tx *sql.Tx) error {
		row, err := scanGitIdentity(tx.QueryRowContext(ctx, "SELECT "+gitIdentityColumns+" FROM git_identities WHERE account=? AND id=?", account, id))
		if err != nil {
			return err
		}
		generation := row.Secret.Generation
		if err := edit(&row.Secret); err != nil {
			return err
		}
		row.Secret.Generation = generation + 1
		body, err := json.Marshal(row.Secret)
		if err != nil {
			return err
		}
		_, err = tx.ExecContext(ctx, "UPDATE git_identities SET secret=? WHERE account=? AND id=?", string(body), account, id)
		return err
	})
}

func (c Credentials) DeleteGitIdentity(ctx context.Context, account, id string) error {
	return Transaction(ctx, c.s.DB, func(tx *sql.Tx) error {
		var deleted string
		if err := tx.QueryRowContext(ctx, "DELETE FROM git_identities WHERE account=? AND id=? RETURNING id", account, id).Scan(&deleted); err != nil {
			return err
		}
		if _, err := tx.ExecContext(ctx, "DELETE FROM git_identity_bindings WHERE account=? AND identity_id=?", account, id); err != nil {
			return err
		}
		_, err := tx.ExecContext(ctx, "DELETE FROM git_identity_defaults WHERE account=? AND identity_id=?", account, id)
		return err
	})
}

func (c Credentials) GitIdentityDefault(ctx context.Context, account string) (string, error) {
	var id string
	err := c.s.Reader.QueryRowContext(ctx, "SELECT identity_id FROM git_identity_defaults WHERE account=?", account).Scan(&id)
	if errors.Is(err, sql.ErrNoRows) {
		err = nil
	}
	return id, err
}

func (c Credentials) SetGitIdentityDefault(ctx context.Context, account, id string) error {
	if id == "" {
		_, err := c.s.DB.ExecContext(ctx, "DELETE FROM git_identity_defaults WHERE account=?", account)
		return err
	}
	var saved string
	return c.s.DB.QueryRowContext(ctx, `INSERT INTO git_identity_defaults(account,identity_id)
		SELECT account,id FROM git_identities WHERE account=? AND id=?
		ON CONFLICT(account) DO UPDATE SET identity_id=excluded.identity_id RETURNING identity_id`, account, id).Scan(&saved)
}

func (c Credentials) GitIdentityBindings(ctx context.Context, account string) ([]GitIdentityBinding, error) {
	rows, err := c.s.Reader.QueryContext(ctx, "SELECT scope,target,node_id,identity_id FROM git_identity_bindings WHERE account=? ORDER BY scope,target,node_id", account)
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	bindings := []GitIdentityBinding{}
	for rows.Next() {
		var b GitIdentityBinding
		if err := rows.Scan(&b.Scope, &b.Target, &b.NodeID, &b.IdentityID); err != nil {
			return nil, err
		}
		bindings = append(bindings, b)
	}
	return bindings, rows.Err()
}

// SetGitIdentityBinding optionally deletes the previous binding in the same transaction.
func (c Credentials) SetGitIdentityBinding(ctx context.Context, account string, binding GitIdentityBinding, previous *GitIdentityBinding) error {
	return Transaction(ctx, c.s.DB, func(tx *sql.Tx) error {
		var saved string
		if err := tx.QueryRowContext(ctx, `INSERT INTO git_identity_bindings(account,scope,target,node_id,identity_id)
			SELECT ?1,?2,?3,?4,?5 WHERE ?5='' OR EXISTS(SELECT 1 FROM git_identities WHERE account=?1 AND id=?5)
			ON CONFLICT(account,scope,target,node_id) DO UPDATE SET identity_id=excluded.identity_id RETURNING identity_id`,
			account, binding.Scope, binding.Target, binding.NodeID, binding.IdentityID).Scan(&saved); err != nil {
			return err
		}
		if previous == nil || (previous.Scope == binding.Scope && previous.Target == binding.Target && previous.NodeID == binding.NodeID) {
			return nil
		}
		_, err := tx.ExecContext(ctx, "DELETE FROM git_identity_bindings WHERE account=? AND scope=? AND target=? AND node_id=? AND identity_id=?",
			account, previous.Scope, previous.Target, previous.NodeID, previous.IdentityID)
		return err
	})
}

func (c Credentials) DeleteGitIdentityBinding(ctx context.Context, account string, binding GitIdentityBinding) error {
	_, err := c.s.DB.ExecContext(ctx, "DELETE FROM git_identity_bindings WHERE account=? AND scope=? AND target=? AND node_id=?",
		account, binding.Scope, binding.Target, binding.NodeID)
	return err
}

func (c Credentials) DeleteGitIdentityBindings(ctx context.Context, account, folder, node, repo string) error {
	_, err := c.s.DB.ExecContext(ctx, `DELETE FROM git_identity_bindings WHERE account=? AND
		((scope='folder' AND target=? AND node_id=?) OR (scope='repo' AND target=? AND node_id=''))`, account, folder, node, repo)
	return err
}
