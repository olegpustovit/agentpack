package state

import (
	"context"
	"database/sql"
	"strings"
)

// AgentDefaults are the mesh-wide defaults for ACP chats.
type AgentDefaults struct {
	AgentpackTools     bool `json:"agentpack_tools"`
	ReplaceSubagents   bool `json:"replace_subagents"`
	BypassPermissions  bool `json:"bypass_permissions"`
	AutoApproveHelpers bool `json:"auto_approve_helpers"`
	// CodeMode and ReplaceShell are snapshotted per chat at start; RemoteCommands is read on every call.
	CodeMode       bool `json:"code_mode"`
	ReplaceShell   bool `json:"replace_shell"`
	RemoteCommands bool `json:"remote_commands"`
}

var agentDefaultFields = []struct {
	key          string
	defaultValue bool
	field        func(*AgentDefaults) *bool
}{
	{"agentpack_tools", true, func(d *AgentDefaults) *bool { return &d.AgentpackTools }},
	{"replace_subagents", true, func(d *AgentDefaults) *bool { return &d.ReplaceSubagents }},
	{"bypass_permissions", false, func(d *AgentDefaults) *bool { return &d.BypassPermissions }},
	{"auto_approve_helpers", false, func(d *AgentDefaults) *bool { return &d.AutoApproveHelpers }},
	{"code_mode", false, func(d *AgentDefaults) *bool { return &d.CodeMode }},
	{"replace_shell", false, func(d *AgentDefaults) *bool { return &d.ReplaceShell }},
	{"remote_commands", true, func(d *AgentDefaults) *bool { return &d.RemoteCommands }},
}

// ValidAgentDefaultKey reports whether a client can update the stored default.
func ValidAgentDefaultKey(key string) bool {
	for _, def := range agentDefaultFields {
		if def.key == key {
			return true
		}
	}
	return false
}

func ReadAgentDefaults(ctx context.Context, db interface {
	QueryRowContext(context.Context, string, ...any) *sql.Row
}) (AgentDefaults, error) {
	var result AgentDefaults
	var query strings.Builder
	query.WriteString("SELECT ")
	args := make([]any, 0, len(agentDefaultFields)*2)
	dest := make([]any, 0, len(agentDefaultFields))
	for i, def := range agentDefaultFields {
		if i > 0 {
			query.WriteString(", ")
		}
		query.WriteString("coalesce(max(CASE WHEN key=? THEN value END), ?)")
		args = append(args, def.key, def.defaultValue)
		dest = append(dest, def.field(&result))
	}
	query.WriteString(" FROM agent_defaults")
	err := db.QueryRowContext(ctx, query.String(), args...).Scan(dest...)
	return result, err
}
