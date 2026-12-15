package crew

import (
	"context"
	"database/sql"
	"errors"
	"io"
	"sync"

	"github.com/olegpustovit/agentpack/internal/native"

	"github.com/zricethezav/gitleaks/v8/detect"
	"github.com/zricethezav/gitleaks/v8/logging"
)

var errMemorySecret = errors.New("memory contains a credential")

var memoryDetector = sync.OnceValues(func() (*detect.Detector, error) {
	// The upstream detector can log the raw match before report redaction.
	logging.Logger = logging.Logger.Output(io.Discard)
	d, err := detect.NewDetectorDefaultConfig()
	if err != nil {
		return nil, err
	}
	d.IgnoreGitleaksAllow = true
	d.Redact = 100
	d.MaxDecodeDepth = 1
	return d, nil
})

func checkMemorySecrets(ctx context.Context, tx *sql.Tx, account string, values ...string) error {
	d, err := memoryDetector()
	if err != nil {
		return err
	}
	for _, value := range values {
		if len(d.DetectContext(ctx, detect.Fragment{Raw: value})) != 0 {
			return errMemorySecret
		}
	}
	if err := ctx.Err(); err != nil {
		return err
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
