package crew

import (
	"context"
	"database/sql"
	"encoding/json"
	"errors"
	"io"
	"strings"
	"sync"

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
	contains := func(secret string) bool {
		secret = strings.TrimSpace(secret)
		if secret == "" {
			return false
		}
		for _, value := range values {
			if strings.Contains(value, secret) {
				return true
			}
		}
		return false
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
	for rows.Next() {
		var kind, stored string
		if err := rows.Scan(&kind, &stored); err != nil {
			return err
		}
		if kind == "signin" {
			var envelope struct{ Data []byte }
			if err := json.Unmarshal([]byte(stored), &envelope); err != nil {
				return err
			}
			if len(envelope.Data) == 0 {
				continue
			}
			var data any
			if json.Unmarshal(envelope.Data, &data) != nil {
				data = string(envelope.Data)
			}
			if contains(stored) || contains(string(envelope.Data)) || containsSignIn(data, true, contains) {
				return errMemorySecret
			}
		} else if contains(stored) {
			return errMemorySecret
		} else if prefix, token, ok := strings.Cut(stored, " "); ok && (strings.EqualFold(prefix, "Bearer") || strings.EqualFold(prefix, "Basic")) && contains(token) {
			return errMemorySecret
		}
	}
	return rows.Err()
}

func containsSignIn(value any, secret bool, contains func(string) bool) bool {
	switch value := value.(type) {
	case string:
		return secret && contains(value)
	case map[string]any:
		for key, field := range value {
			switch strings.ToLower(strings.ReplaceAll(key, "_", "")) {
			case "access", "refresh", "key", "apikey", "token", "accesstoken", "refreshtoken", "idtoken", "clientsecret", "password":
				if containsSignIn(field, true, contains) {
					return true
				}
			default:
				if containsSignIn(field, false, contains) {
					return true
				}
			}
		}
	case []any:
		for _, entry := range value {
			if containsSignIn(entry, secret, contains) {
				return true
			}
		}
	}
	return false
}
