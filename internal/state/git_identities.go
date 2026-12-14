package state

import (
	"context"
	"database/sql"
	"encoding/json"
	"errors"
	"math"

	"github.com/olegpustovit/agentpack/internal/native"
)

// GitIdentity is an account's Git author and sign-in. Its secret is one renewed replication cell.
type GitIdentity struct {
	ID, Account, Label, Name, Email, CreatedNode string
	CreatedAt                                    int64
	Secret                                       GitIdentitySecret `json:"-"`
	Sealed, Connected                            bool              `json:"-"`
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

const gitIdentityFields = "id,account,label,name,email,created_node,created_at"
const gitIdentityColumns = gitIdentityFields + ",secret"
const gitIdentitySealed = "CASE WHEN json_valid(secret) THEN json_type(secret,'$.seal_format') IS NOT NULL ELSE 0 END"
const gitIdentitySelect = gitIdentityColumns + "," + gitIdentitySealed + ",0"
const gitHubToken = "coalesce(secret->>'gh_token','')"
const gitHubConnected = "CASE WHEN (" + gitIdentitySealed + ") THEN coalesce(secret->>'gh_connected',0) ELSE " +
	gitHubToken + "<>'' AND instr(" + gitHubToken + ",char(0))=0 AND instr(" + gitHubToken + ",char(10))=0 AND instr(" + gitHubToken + ",char(13))=0 END"
const gitIdentityMetadataSelect = gitIdentityFields + `,json_object(
 'ssh_public',secret->'$.ssh_public','gh_login',secret->'$.gh_login','gh_verified_emails',secret->'$.gh_verified_emails',
 'gh_noreply',secret->'$.gh_noreply','gh_scopes',secret->'$.gh_scopes','gh_ssh_aliases',secret->'$.gh_ssh_aliases',
 'key_on_github',secret->'$.key_on_github','generation',secret->'$.generation'),` + gitIdentitySealed + "," + gitHubConnected

// GitIdentityCodec bridges the gateway's local Vault into this repository.
// A Seal callback is supplied only from inside a write fence.
type GitIdentityCodec struct {
	Open func(account, id string, cell []byte) (GitIdentitySecret, error)
	Seal func(account, id string, previous []byte, next GitIdentitySecret) ([]byte, error)
}

func (c Credentials) WithGitIdentityCodec(codec GitIdentityCodec) Credentials {
	c.gitCodec = codec
	return c
}

func (c Credentials) scanGitIdentity(row interface{ Scan(...any) error }, metadataOnly bool) (GitIdentity, []byte, error) {
	var identity GitIdentity
	var secret []byte
	if err := row.Scan(&identity.ID, &identity.Account, &identity.Label, &identity.Name, &identity.Email, &identity.CreatedNode, &identity.CreatedAt, &secret, &identity.Sealed, &identity.Connected); err != nil {
		return identity, nil, err
	}
	if identity.Sealed && !metadataOnly {
		if c.gitCodec.Open == nil {
			return identity, nil, errors.New("sealed git identity requires a Vault reader")
		}
		var err error
		identity.Secret, err = c.gitCodec.Open(identity.Account, identity.ID, secret)
		return identity, secret, err
	}
	if json.Unmarshal(secret, &identity.Secret) != nil {
		return identity, nil, errors.New("unreadable git identity secret")
	}
	return identity, secret, nil
}

func (c Credentials) GitIdentity(ctx context.Context, account, id string) (GitIdentity, error) {
	identity, _, err := c.scanGitIdentity(c.s.Reader.QueryRowContext(ctx, "SELECT "+gitIdentitySelect+" FROM git_identities WHERE account=? AND id=?", account, id), false)
	return identity, err
}

func (c Credentials) GitIdentities(ctx context.Context, account string) ([]GitIdentity, error) {
	return c.gitIdentities(ctx, account, false)
}

type GitIdentityDelivery struct {
	ID, Label, Name, Email string
	Material               native.GitIdentityDelivery
}

const gitDeliverySelect = "SELECT id,label,name,email,secret," + gitIdentitySealed + " FROM git_identities WHERE account=?"

func scanGitIdentityDelivery(row interface{ Scan(...any) error }, open func(string, []byte) (native.GitIdentityDelivery, error)) (GitIdentityDelivery, error) {
	var identity GitIdentityDelivery
	var value []byte
	var sealed bool
	if err := row.Scan(&identity.ID, &identity.Label, &identity.Name, &identity.Email, &value, &sealed); err != nil {
		return identity, err
	}
	var err error
	if sealed {
		identity.Material, err = open(identity.ID, value)
	} else {
		defer clear(value)
		identity.Material, err = native.DecodeLegacyGitDelivery(value)
	}
	return identity, err
}

func (c Credentials) GitIdentityForDelivery(ctx context.Context, account, id string, open func(string, []byte) (native.GitIdentityDelivery, error)) (GitIdentityDelivery, error) {
	return scanGitIdentityDelivery(c.s.Reader.QueryRowContext(ctx, gitDeliverySelect+" AND id=?", account, id), open)
}

func (c Credentials) GitIdentitiesForDelivery(ctx context.Context, account string, open func(string, []byte) (native.GitIdentityDelivery, error)) ([]GitIdentityDelivery, error) {
	rows, err := c.s.Reader.QueryContext(ctx, gitDeliverySelect+" ORDER BY created_at,id", account)
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	var identities []GitIdentityDelivery
	for rows.Next() {
		identity, err := scanGitIdentityDelivery(rows, open)
		if err != nil {
			return nil, err
		}
		identities = append(identities, identity)
	}
	return identities, rows.Err()
}

// GitIdentityMetadata and GitIdentitiesMetadata read public fields without needing the key.
func (c Credentials) GitIdentityMetadata(ctx context.Context, account, id string) (GitIdentity, error) {
	identity, _, err := c.scanGitIdentity(c.s.Reader.QueryRowContext(ctx, "SELECT "+gitIdentityMetadataSelect+" FROM git_identities WHERE account=? AND id=?", account, id), true)
	return identity, err
}

func (c Credentials) GitIdentitiesMetadata(ctx context.Context, account string) ([]GitIdentity, error) {
	return c.gitIdentities(ctx, account, true)
}

func (c Credentials) gitIdentities(ctx context.Context, account string, metadataOnly bool) ([]GitIdentity, error) {
	columns := gitIdentitySelect
	if metadataOnly {
		columns = gitIdentityMetadataSelect
	}
	rows, err := c.s.Reader.QueryContext(ctx, "SELECT "+columns+" FROM git_identities WHERE account=? ORDER BY created_at,id", account)
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	result := []GitIdentity{}
	for rows.Next() {
		identity, _, err := c.scanGitIdentity(rows, metadataOnly)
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
		FROM git_identities WHERE account=?1 AND (CASE WHEN (`+gitIdentitySealed+`)
		THEN coalesce(secret->>'gh_connected',0) ELSE `+gitHubToken+`<>'' END)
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
	return c.insertGitIdentity(ctx, c.s.DB, identity)
}

func (c Credentials) insertGitIdentity(ctx context.Context, db interface {
	ExecContext(context.Context, string, ...any) (sql.Result, error)
}, identity GitIdentity) error {
	var secret []byte
	var err error
	if c.gitCodec.Seal != nil {
		secret, err = c.gitCodec.Seal(identity.Account, identity.ID, nil, identity.Secret)
	} else {
		secret, err = json.Marshal(identity.Secret)
	}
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
				if err := c.insertGitIdentity(ctx, tx, identity); err != nil {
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
		row, cell, err := c.scanGitIdentity(tx.QueryRowContext(ctx, "SELECT "+gitIdentitySelect+" FROM git_identities WHERE account=? AND id=?", account, id), false)
		if err != nil {
			return err
		}
		if row.Sealed && c.gitCodec.Seal == nil {
			return errors.New("sealed git identity requires a mesh write fence")
		}
		generation := row.Secret.Generation
		if generation == math.MaxInt64 {
			return errors.New("git identity generation exhausted")
		}
		if err := edit(&row.Secret); err != nil {
			return err
		}
		row.Secret.Generation = generation + 1
		var body []byte
		if row.Sealed {
			body, err = c.gitCodec.Seal(account, id, cell, row.Secret)
		} else {
			body, err = json.Marshal(row.Secret)
		}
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
