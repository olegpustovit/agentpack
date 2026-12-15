package native

import (
	"database/sql"
	"encoding/json"
	"strings"
)

// MatchLegacyCredentialRows screens text against a caller's account-scoped
// query. Rows contain a kind (value or signin) and the legacy credential cell.
func MatchLegacyCredentialRows(rows *sql.Rows, values ...string) (bool, error) {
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
	for rows.Next() {
		var kind, stored string
		if err := rows.Scan(&kind, &stored); err != nil {
			return false, err
		}
		if kind == "signin" {
			var envelope struct{ Data []byte }
			if err := json.Unmarshal([]byte(stored), &envelope); err != nil {
				return false, err
			}
			if len(envelope.Data) == 0 {
				continue
			}
			var data any
			if json.Unmarshal(envelope.Data, &data) != nil {
				data = string(envelope.Data)
			}
			if contains(stored) || contains(string(envelope.Data)) || containsSignIn(data, true, contains) {
				return true, nil
			}
		} else if contains(stored) {
			return true, nil
		} else if prefix, token, ok := strings.Cut(stored, " "); ok && (strings.EqualFold(prefix, "Bearer") || strings.EqualFold(prefix, "Basic")) && contains(token) {
			return true, nil
		}
	}
	return false, rows.Err()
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
