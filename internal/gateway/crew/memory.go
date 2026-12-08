package crew

import (
	"context"
	"encoding/json"
	"net/http"

	runtimecrew "github.com/olegpustovit/agentpack/internal/crew"
	"github.com/olegpustovit/agentpack/internal/state"
)

// Temporary wave-two integration stub. Replaced by the memory lane.
type Memory struct{ Store *state.Store }
type MemoryReceiptEntry struct {
	ID string `json:"id"`
}
type MemorySelection struct {
	Prompt    string               `json:"-"`
	Memories  []MemoryReceiptEntry `json:"memories"`
	NotLoaded []MemoryReceiptEntry `json:"not_loaded"`
	Tokens    int                  `json:"memories_tokens"`
}

func (Memory) Handler(func(*http.Request) string) http.Handler { return http.NotFoundHandler() }
func (Memory) Call(context.Context, runtimecrew.Binding, string, json.RawMessage) (json.RawMessage, error) {
	return nil, state.ErrCrewUnavailable
}
func (Memory) Select(context.Context, string, string, string, string) (MemorySelection, error) {
	return MemorySelection{Memories: []MemoryReceiptEntry{}, NotLoaded: []MemoryReceiptEntry{}}, nil
}
