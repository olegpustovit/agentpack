package crew

import (
	"context"
	"database/sql"
	"errors"

	"github.com/olegpustovit/agentpack/internal/native"
)

var errMemorySecret = errors.New("memory contains a credential")

func checkMemorySecrets(ctx context.Context, tx *sql.Tx, account string, values ...string) error {
	codec := native.InstalledSecretCodec()
	for _, value := range values {
		match, err := codec.ScreenCredentialText(ctx, value)
		if err != nil {
			return err
		}
		if match {
			return errMemorySecret
		}
	}
	// Vault and Git identities use email ownership. Shared provider sign-ins
	// have no account column. Never return credential material from this check.
	rows, err := tx.QueryContext(ctx, `WITH owner AS (SELECT email FROM users WHERE incarnation=?)
		 SELECT 'value',atom FROM mcp_credentials, json_tree(state) WHERE account IN owner AND type='text'
		   AND (path IN ('$.env','$.headers') OR (path='$.token' AND key IN ('access_token','refresh_token')))
		 UNION ALL SELECT 'value',coalesce(json_extract(client,'$.client_secret'),'') FROM mcp_credentials WHERE account IN owner AND client<>''
		 UNION ALL SELECT 'value',atom FROM git_identities, json_tree(secret) WHERE account IN owner AND path='$' AND key IN ('ssh_private','gh_token') AND type='text'
		 UNION ALL SELECT 'signin',value FROM agent_credentials`, account)
	if err != nil {
		return err
	}
	defer rows.Close()
	match, err := native.MatchLegacyCredentialRows(rows, values...)
	if match {
		return errMemorySecret
	}
	return err
}
