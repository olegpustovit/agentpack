package crew

import (
	"context"
	"crypto/sha256"
	"database/sql"
	"encoding/hex"
	"encoding/json"
	"errors"
	"strings"
	"unicode/utf8"

	runtimecrew "github.com/olegpustovit/agentpack/internal/crew"
	"github.com/olegpustovit/agentpack/internal/state"
)

// maxUpdates bounds one turn's mid-turn posts; the cadence itself is the agent's state transitions, never a timer.
const maxUpdates = 20

// postUpdate lets a running turn speak in the thread before it ends. The op ID is the turn plus the text,
// so a retried call lands once and a repeated sentence is not posted twice. Called with s.mu held.
func (s *Service) postUpdate(ctx context.Context, b runtimecrew.Binding, raw json.RawMessage) (json.RawMessage, error) {
	var in runtimecrew.PostUpdate
	text := ""
	if json.Unmarshal(raw, &in) == nil {
		text = strings.TrimSpace(in.Text)
	}
	if text == "" || utf8.RuneCountInString(text) > 600 || !utf8.ValidString(text) {
		return nil, state.ErrCrewInvalid
	}
	if err := state.Transaction(ctx, s.store.Reader, func(tx *sql.Tx) error {
		return checkMemorySecrets(ctx, tx, b.AccountID, text)
	}); err != nil {
		return nil, err
	}
	turn, err := s.store.CrewTurn(ctx, b.AccountID, b.TurnID)
	if err != nil {
		return nil, err
	}
	prefix := "update:" + b.TurnID + ":"
	sum := sha256.Sum256([]byte(text))
	op := prefix + hex.EncodeToString(sum[:6])
	var posted int
	if err := s.store.Reader.QueryRowContext(ctx, "SELECT count(*) FROM crew_items WHERE account=? AND thread_id=? AND op_id GLOB ?", b.AccountID, b.ThreadID, prefix+"*").Scan(&posted); err != nil {
		return nil, err
	}
	if _, err := s.store.CrewItemByOp(ctx, b.AccountID, b.ThreadID, op); errors.Is(err, state.ErrCrewNotFound) && posted >= maxUpdates {
		return nil, state.ErrCrewInvalid
	}
	_, err = s.store.AppendItem(ctx, b.AccountID, state.CrewItem{ThreadID: b.ThreadID, AuthorKind: "agent", AuthorID: b.AgentID, Kind: "message",
		ReplyTo: turn.TriggerSeq, OpID: op, Body: jsonBody(map[string]string{"text": text, "turn_id": b.TurnID})})
	return json.RawMessage(`{"ok":true}`), err
}
