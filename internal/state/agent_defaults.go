package state

import (
	"context"
	"database/sql"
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

func ReadAgentDefaults(ctx context.Context, db interface {
	QueryRowContext(context.Context, string, ...any) *sql.Row
}) (AgentDefaults, error) {
	var result AgentDefaults
	err := db.QueryRowContext(ctx, `SELECT
		coalesce(max(CASE WHEN key='agentpack_tools' THEN value END), 1),
		coalesce(max(CASE WHEN key='replace_subagents' THEN value END), 1),
		coalesce(max(CASE WHEN key='bypass_permissions' THEN value END), 0),
		coalesce(max(CASE WHEN key='auto_approve_helpers' THEN value END), 0),
		coalesce(max(CASE WHEN key='code_mode' THEN value END), 0),
		coalesce(max(CASE WHEN key='replace_shell' THEN value END), 0),
		coalesce(max(CASE WHEN key='remote_commands' THEN value END), 1)
		FROM agent_defaults`).
		Scan(&result.AgentpackTools, &result.ReplaceSubagents, &result.BypassPermissions, &result.AutoApproveHelpers,
			&result.CodeMode, &result.ReplaceShell, &result.RemoteCommands)
	return result, err
}
