package state

import (
	"context"
	"database/sql"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"maps"
	"slices"
	"strings"
)

type fieldKind uint8

const (
	local fieldKind = iota
	shared
	owned
	renewed
)

type fieldPolicy struct {
	owner string
	// An owned table can list fields a peer may update independently of the owner.
	shared string
	// A renewed field carries the revision alongside the value in one JSON cell.
	renew map[string]string
}

// The default for an unlisted table (and for generated columns) is local.
var fieldPolicies = map[string]fieldPolicy{
	"acp_session_owners":          {owner: "node_id"},
	"agent_credentials":           {renew: map[string]string{"value": "rev"}},
	"agent_defaults":              {},
	"agent_snapshots":             {owner: "node_id"},
	"archive_blobs":               {},
	"archive_edits":               {},
	"archive_event_clocks":        {},
	"blob_locations":              {owner: "node_id"},
	"cache_locations":             {owner: "node_id"},
	"conversation_events":         {owner: "sessions.node_id"},
	"crew_agents":                 {},
	"crew_items":                  {},
	"crew_members":                {renew: map[string]string{"spec": "rev"}},
	"crew_memories":               {},
	"crew_threads":                {owner: "node_id", shared: "-row -1 account created_at spec", renew: map[string]string{"spec": "rev"}},
	"crew_turns":                  {renew: map[string]string{"execution": "rev"}},
	"crew_wakes":                  {},
	"crew_wake_runs":              {},
	"git_identities":              {renew: map[string]string{"secret": "generation"}},
	"git_identity_bindings":       {},
	"git_identity_defaults":       {},
	"issue_counts":                {owner: "node_id"},
	"issues":                      {},
	"limit_samples":               {owner: "node_id"},
	"limits":                      {owner: "node_id"},
	"mcp_credential_approvals":    {},
	"mcp_credentials":             {renew: map[string]string{"state": "generation"}},
	"mesh_nodes":                  {owner: "node_id"},
	"mesh_settings":               {},
	"node_settings":               {owner: "node_id"},
	"omp_settings":                {},
	"app_instances":               {owner: "node_id"},
	"project_app_configs":         {},
	"project_app_secret_bindings": {},
	"project_packs":               {},
	"push_keys":                   {},
	"push_subscriptions":          {},
	"registry_drafts":             {},
	"registry_heads":              {},
	"registry_names":              {},
	"registry_objects":            {},
	"registry_tombstones":         {},
	"sessions":                    {owner: "node_id", shared: "name title closed_at archived_at archived_seq"},
	"usage_hourly":                {owner: "node_id"},
	"users":                       {},
}

func (p fieldPolicy) kind(column string) fieldKind {
	if p.renew[column] != "" {
		return renewed
	}
	if p.owner != "" && !slices.Contains(strings.Fields(p.shared), column) {
		return owned
	}
	return shared
}

type tableFields struct {
	fieldPolicy
	keys     []string
	blobs    map[string]bool
	defaults map[string]string
	columns  []string
}

type schemaReader interface {
	QueryContext(context.Context, string, ...any) (*sql.Rows, error)
}

func loadFields(ctx context.Context, db schemaReader, schemaVersion int) (map[string]tableFields, error) {
	out := make(map[string]tableFields, len(fieldPolicies))
	for _, table := range slices.Sorted(maps.Keys(fieldPolicies)) {
		if schemaVersion < crewSchema && strings.HasPrefix(table, "crew_") {
			continue
		}
		fields := tableFields{fieldPolicy: fieldPolicies[table], blobs: map[string]bool{}, defaults: map[string]string{}}
		rows, err := db.QueryContext(ctx, "SELECT name,type,pk,coalesce(dflt_value,'NULL') FROM pragma_table_info(?) ORDER BY pk,name", table)
		if err != nil {
			return nil, err
		}
		for rows.Next() {
			var name, typ, fallback string
			var pk int
			if err := rows.Scan(&name, &typ, &pk, &fallback); err != nil {
				rows.Close()
				return nil, err
			}
			if pk != 0 {
				fields.keys = append(fields.keys, name)
				fields.blobs[name] = strings.EqualFold(typ, "BLOB")
			} else {
				fields.columns = append(fields.columns, name)
				fields.defaults[name] = fallback
			}
		}
		if err := errors.Join(rows.Err(), rows.Close()); err != nil {
			return nil, err
		}
		if len(fields.keys) == 0 {
			return nil, fmt.Errorf("replicated table %s needs a primary key", table)
		}
		out[table] = fields
	}
	return out, nil
}

func ident(identifier string) string {
	return "\"" + strings.ReplaceAll(identifier, "\"", "\"\"") + "\""
}
func literal(value string) string { return "'" + strings.ReplaceAll(value, "'", "''") + "'" }

func (f tableFields) keySQL(ref string) string {
	keys := make([]string, len(f.keys))
	for i, key := range f.keys {
		keys[i] = ref + ident(key)
		if f.blobs[key] {
			keys[i] = "hex(" + keys[i] + ")"
		}
	}
	return "CAST(json_array(" + strings.Join(keys, ",") + ") AS BLOB)"
}

func (f tableFields) keyValues(raw []byte) ([]any, error) {
	var values []json.RawMessage
	if json.Unmarshal(raw, &values) != nil || len(values) != len(f.keys) {
		return nil, errors.New("invalid replicated primary key")
	}
	out := make([]any, len(values))
	for i, value := range values {
		var text string
		var number int64
		switch {
		case value[0] == '"' && json.Unmarshal(value, &text) == nil:
			if f.blobs[f.keys[i]] {
				blob, err := hex.DecodeString(text)
				if err != nil {
					return nil, err
				}
				out[i] = blob
			} else {
				out[i] = text
			}
		case !f.blobs[f.keys[i]] && value[0] != 'n' && json.Unmarshal(value, &number) == nil:
			out[i] = number
		default:
			return nil, errors.New("invalid replicated primary key value")
		}
	}
	return out, nil
}

func (f tableFields) where() string {
	parts := make([]string, len(f.keys))
	for i, key := range f.keys {
		parts[i] = ident(key) + "=?"
	}
	return strings.Join(parts, " AND ")
}

// TextKey decodes the single text key of a replicated table.
func TextKey(pk []byte) (string, bool) {
	var key []string
	if json.Unmarshal(pk, &key) != nil || len(key) != 1 || key[0] == "" {
		return "", false
	}
	return key[0], true
}
