// Package crew defines the identity and outcome shared by Crew, state and MCP.
package crew

import (
	"errors"
	"strings"
)

var ErrCharterOwnerTrigger = errors.New("update_charter requires a turn triggered by the owner")

const CharterNoticePrefix = "charter:"

type CharterPatch struct {
	Name         *string  `json:"name,omitempty"`
	Job          *string  `json:"job,omitempty"`
	Instructions *string  `json:"instructions,omitempty"`
	Handles      []string `json:"handles,omitzero"`
	HandsOff     *string  `json:"hands_off,omitempty"`
	DoneWhen     *string  `json:"done_when,omitempty"`
}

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
