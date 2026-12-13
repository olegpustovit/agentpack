// Package crew defines the identity and outcome shared by Crew, state and MCP.
package crew

import (
	"errors"
	"path/filepath"
	"strings"
)

// Image is a file the owner attached to a thread message.
type Image struct {
	Sha    string `json:"sha"`
	Name   string `json:"name,omitempty"`
	Mime   string `json:"mime,omitempty"` // as the browser reported it, for display only
	Width  int    `json:"width,omitempty"`
	Height int    `json:"height,omitempty"`
}

// ThreadBlobDir holds a thread's attachments, on the gateway that owns the thread.
func ThreadBlobDir(home, thread string) string {
	return filepath.Join(home, "crew", "threads", thread)
}

var ErrCharterOwnerTrigger = errors.New("update_charter requires a turn triggered by the owner")

// ErrNoActiveTurn means a Crew tool call is not bound to a running turn of its agent.
var ErrNoActiveTurn = errors.New("no active Crew turn")

const CharterNoticePrefix = "charter:"

type ProgressUpdate struct {
	Text string `json:"text" jsonschema:"One short, public-facing phrase describing your current work."`
}

type PostUpdate struct {
	Text string `json:"text" jsonschema:"One to three sentences in your own voice, posted to the thread now."`
}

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
