package network

import (
	"context"
	"crypto/sha256"
	"database/sql"
	"encoding/hex"
	"encoding/json"
	"time"

	"github.com/olegpustovit/agentpack/internal/acp"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state"
)

type FirstPromptImage struct {
	Name   string `json:"name"`
	Width  int    `json:"width"`
	Height int    `json:"height"`
	Data   []byte `json:"data"`
}

// FirstQueuedPrompt prepares the first transcript event for a chat before its worker starts.
func FirstQueuedPrompt(text, queueID string, images []FirstPromptImage, mentions []acp.PromptMention, source session.Actor) QueuedPrompt {
	input := acp.PromptInput{Text: text, QueueID: queueID, Mentions: mentions}
	for _, image := range images {
		sum := sha256.Sum256(image.Data)
		input.Images = append(input.Images, acp.PromptImage{Sha: hex.EncodeToString(sum[:]), Name: SanitizePromptImageName(image.Name), Width: image.Width, Height: image.Height})
	}
	if source.Chat != "" {
		input.From = &acp.PromptFrom{Session: source.Chat, Agent: source.Agent, Kind: "start"}
	}
	return QueuedPrompt{ID: queueID, Input: input}
}

// AppendStartingPrompt persists a queued prompt before the worker takes over.
func AppendStartingPrompt(ctx context.Context, tx *sql.Tx, id string, item QueuedPrompt) error {
	now := time.Now()
	entry := acp.LogEntry{TS: now.UnixMilli(), Kind: "queued_prompt", Payload: QueuedPromptPayload(item)}
	err := tx.QueryRowContext(ctx, `UPDATE sessions SET last_seq=last_seq+1,last_event_at=?,
		title=CASE WHEN title='' THEN ? ELSE title END
		WHERE id=? AND conversation_state='starting' AND ended_at=0 AND archived_at=0 AND node_id=`+state.LocalNodeSQL+` RETURNING last_seq`,
		now.UnixNano(), TitleFromPrompt(item.Input.Text), id).Scan(&entry.Seq)
	if err != nil {
		return err
	}
	_, err = tx.ExecContext(ctx, "INSERT INTO conversation_events(session_id,seq,body) VALUES (?,?,?)", id, entry.Seq, string(MustRawJSON(entry)))
	return err
}

// AppendRemovedStartingPrompt records deletion in the log the new worker will replay.
func AppendRemovedStartingPrompt(ctx context.Context, tx *sql.Tx, id, queueID string) error {
	now := time.Now()
	entry := acp.LogEntry{TS: now.UnixMilli(), Kind: "dequeued_prompt", Payload: MustRawJSON(map[string]string{"queueId": queueID, "reason": "removed"})}
	err := tx.QueryRowContext(ctx, `UPDATE sessions SET last_seq=last_seq+1,last_event_at=?
			WHERE id=? AND conversation_state='starting' AND ended_at=0 AND archived_at=0 AND node_id=`+state.LocalNodeSQL+` RETURNING last_seq`, now.UnixNano(), id).Scan(&entry.Seq)
	if err != nil {
		return err
	}
	_, err = tx.ExecContext(ctx, "INSERT INTO conversation_events(session_id,seq,body) VALUES (?,?,?)", id, entry.Seq, string(MustRawJSON(entry)))
	return err
}

// RecordConversationStop ends a chat's transcript with why it stopped. Only call it while no worker writes the log.
// It appends the two rows directly instead of restoring the replay tail into a log.
func RecordConversationStop(ctx context.Context, store *state.Store, id string, notice map[string]any) error {
	return state.Transaction(ctx, store.DB, func(tx *sql.Tx) error { return RecordConversationStopTx(ctx, tx, id, notice) })
}

// RecordConversationStopTx is RecordConversationStop inside a caller's transaction. A notice that names its own severity keeps it;
// a nil notice records only the exit.
func RecordConversationStopTx(ctx context.Context, tx *sql.Tx, id string, notice map[string]any) error {
	now := time.Now()
	entries := []acp.LogEntry{{TS: now.UnixMilli(), Kind: "agent_exit", Payload: json.RawMessage(`{}`)}}
	if notice != nil {
		notice["sessionUpdate"] = "notice"
		if _, set := notice["severity"]; !set {
			notice["severity"] = "error"
		}
		entries = append([]acp.LogEntry{{TS: now.UnixMilli(), Kind: "notice", Payload: MustRawJSON(notice)}}, entries...)
	}
	for _, entry := range entries {
		if err := tx.QueryRowContext(ctx, `UPDATE sessions SET last_seq=last_seq+1,last_event_at=?
			WHERE id=? AND archived_at=0 AND node_id=`+state.LocalNodeSQL+` RETURNING last_seq`, now.UnixNano(), id).Scan(&entry.Seq); err != nil {
			return err
		}
		if _, err := tx.ExecContext(ctx, "INSERT INTO conversation_events(session_id,seq,body) VALUES (?,?,?)", id, entry.Seq, string(MustRawJSON(entry))); err != nil {
			return err
		}
	}
	return nil
}
