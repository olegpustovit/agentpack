// Package crew defines the identity and outcome shared by the crew gateway and worker.
package crew

import "strings"

const Purpose = "crew"

func Supported(name string) bool { return isolationSupported && name == "claude" }

// Binding names exactly one attempt. AccountID is the immutable account incarnation.
type Binding struct {
	AccountID string
	ThreadID  string
	AgentID   string
	TurnID    string
	Attempt   int
}

func (b Binding) Valid() bool {
	return b.Attempt > 0 && strings.TrimSpace(b.AccountID) != "" && strings.TrimSpace(b.ThreadID) != "" &&
		strings.TrimSpace(b.AgentID) != "" && strings.TrimSpace(b.TurnID) != ""
}

// Access is private connection material for the crew-only MCP ingress.
type Access struct {
	Binding Binding
	URL     string
	Token   string
}

const (
	TokenPrefix = "crew-"
	MCPPath     = "/mcp/crew"
	MCPName     = "agentpack_crew"
)

type Usage struct {
	Used   *int64   `json:"used"`
	Size   *int64   `json:"size"`
	Input  *int64   `json:"input"`
	Output *int64   `json:"output"`
	Cost   *float64 `json:"cost"`
}

type Result struct {
	SessionID string
	Message   string
	Usage     Usage
}
