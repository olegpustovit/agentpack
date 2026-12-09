package crew

import (
	"encoding/json"
	"net/http"

	"github.com/olegpustovit/agentpack/internal/state"
)

type receiptEntry struct {
	ID        string `json:"id,omitempty"`
	Seq       int64  `json:"seq"`
	Kind      string `json:"kind"`
	Bytes     int    `json:"bytes"`
	Name      string `json:"name,omitempty"`
	SessionID string `json:"session_id,omitempty"`
}

type receipt struct {
	TurnID             string         `json:"turn_id"`
	AgentID            string         `json:"agent_id"`
	Harness            string         `json:"harness"`
	HarnessReason      string         `json:"harness_reason,omitempty"`
	Model              string         `json:"model"`
	CharterRev         int64          `json:"charter_rev"`
	InstructionsBytes  int            `json:"instructions_bytes"`
	InstructionsTokens int            `json:"instructions_tokens"`
	SummaryBytes       int            `json:"summary_bytes"`
	SummaryThrough     int64          `json:"summary_through"`
	ContextStart       int64          `json:"context_start_seq"`
	Posts              []receiptEntry `json:"posts"`
	PostsCount         int            `json:"posts_count"`
	PostsBytes         int            `json:"posts_bytes"`
	PostsTokens        int            `json:"posts_tokens"`
	Trigger            receiptEntry   `json:"trigger"`
	Results            []receiptEntry `json:"results"`
	MemorySelection
}

func (s *Service) turnReceipt(_ http.ResponseWriter, r *http.Request, account string) (any, error) {
	t, err := s.store.CrewTurn(r.Context(), account, r.PathValue("turn"))
	if err != nil {
		return nil, err
	}
	if t.ThreadID != r.PathValue("id") || len(t.Receipt) == 0 || string(t.Receipt) == "null" {
		return nil, state.ErrCrewNotFound
	}
	var fields map[string]json.RawMessage
	if err := json.Unmarshal(t.Receipt, &fields); err != nil {
		return nil, err
	}
	if fields == nil {
		return nil, state.ErrCrewNotFound
	}
	if t.SessionID != "" {
		fields["session_id"] = jsonBody(t.SessionID)
	}
	fields["usage"] = jsonBody(t.Usage)
	return fields, nil
}
