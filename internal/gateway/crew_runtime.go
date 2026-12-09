package gateway

import (
	"bytes"
	"context"
	"crypto/sha256"
	"database/sql"
	"encoding/json"
	"errors"
	"fmt"
	"net/http"
	"path/filepath"
	"strings"
	"time"

	"github.com/olegpustovit/agentpack/internal/acp"
	runtimecrew "github.com/olegpustovit/agentpack/internal/crew"
	"github.com/olegpustovit/agentpack/internal/gateway/crew"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state"
)

func (g *Gateway) RunCrewTurn(ctx context.Context, agent state.CrewAgent, harness, model string, admit func(context.Context, string, string) (string, []runtimecrew.Image, error), binding runtimecrew.Binding) (out runtimecrew.Result, err error) {
	if err := g.store.ValidateCrewBinding(ctx, binding); err != nil {
		return out, err
	}
	info, err := g.crewChat(ctx, binding, agent.Name, harness)
	if err != nil {
		return out, err
	}
	out.SessionID = info.ID
	// Startup has its own budget. The prompt runs until it finishes or Crew cancels it.
	ready, stopWaiting := context.WithTimeout(ctx, sessionStartTimeout)
	defer stopWaiting()
	ticker := time.NewTicker(250 * time.Millisecond)
	defer ticker.Stop()
	var record network.WorkerRecord
	for {
		info, err = session.StoredSession(ready, g.store.Reader, info.ID)
		if err != nil {
			return out, err
		}
		if !info.EndedAt.IsZero() {
			return out, errors.New("crew chat ended before accepting a prompt")
		}
		if info.ConversationState != "starting" {
			record, err = g.workerRecord(ready, info.ID)
			if err != nil {
				return out, fmt.Errorf("locate crew chat worker: %w", err)
			}
			break
		}
		select {
		case <-ready.Done():
			return out, ready.Err()
		case <-ticker.C:
		}
	}
	stopWaiting()
	model, err = g.configureCrewModel(ctx, record, model)
	if err != nil {
		return out, err
	}
	prompt, images, err := admit(ctx, info.ID, model)
	if err != nil {
		return out, err
	}
	path, body := "/conversation/prompt", any(map[string]string{"text": prompt})
	if len(images) > 0 {
		if err := g.copyCrewImages(ctx, binding.ThreadID, info.ID, images); err != nil {
			return out, err
		}
		files := make([]map[string]any, len(images))
		for i, image := range images {
			files[i] = map[string]any{"sha": image.Sha, "name": image.Name, "width": image.Width, "height": image.Height}
		}
		path, body = "/conversation/prompt/images", map[string]any{"text": prompt, "images": files}
	}
	var cursor int64
	if err := g.store.Reader.QueryRowContext(ctx, "SELECT last_seq FROM sessions WHERE id=?", info.ID).Scan(&cursor); err != nil {
		return out, err
	}
	startCursor := cursor
	queueID := crewPromptID(binding.TurnID, binding.Attempt)
	status, err := crewWorkerRequest(ctx, record, http.MethodPost, path, queueID, body)
	if err != nil || status != http.StatusOK {
		// Submission can race with a canceled or lost HTTP response.
		return out, errors.Join(err, fmt.Errorf("submit crew prompt: HTTP %d", status), g.stopCrewPrompt(ctx, record, queueID, startCursor))
	}
	reply := crewChatReply{queueID: queueID}
	for {
		done, err := g.readCrewReply(ctx, info.ID, &cursor, &reply)
		if ctx.Err() != nil {
			out.Usage = reply.usage
			return out, errors.Join(ctx.Err(), g.stopCrewPrompt(ctx, record, queueID, startCursor))
		}
		if err != nil {
			return out, errors.Join(err, g.stopCrewPrompt(ctx, record, queueID, startCursor))
		}
		if done {
			if final := g.finalCrewReply(ctx, info.ID, queueID, startCursor); final.started {
				reply = final
			}
			out.Usage, out.Message = reply.usage, strings.ToValidUTF8(reply.message.String(), "�")
			return out, reply.failure
		}
		select {
		case <-ctx.Done():
		case <-ticker.C:
		}
	}
}

func (g *Gateway) crewChat(ctx context.Context, b runtimecrew.Binding, name, harness string) (session.SessionInfo, error) {
	actor := session.BrowserActor("")
	actor.Account, actor.Incarnation = true, b.AccountID
	if err := g.store.Reader.QueryRowContext(ctx, "SELECT email FROM users WHERE incarnation=? AND disabled=0 AND role='owner'", b.AccountID).Scan(&actor.User); err != nil {
		return session.SessionInfo{}, fmt.Errorf("resolve crew owner: %w", err)
	}
	if !harnessHasCodeMode(harness) {
		return session.SessionInfo{}, errors.New("crew harness does not support code mode")
	}
	directory, err := crew.EnsureWorkspace(g.options.Home, b.AgentID)
	if err != nil {
		return session.SessionInfo{}, fmt.Errorf("prepare crew workspace: %w", err)
	}
	link := &session.CrewLink{ThreadID: b.ThreadID, AgentID: b.AgentID, TurnChat: true}
	var id string
	// Resume only a chat that started; a failed start leaves a row without a native session.
	err = g.store.Reader.QueryRowContext(ctx, "SELECT id FROM sessions WHERE node_id="+state.LocalNodeSQL+" AND directory=? AND harness=? AND crew_link=? AND archived_at=0 AND agent_session_id!=''"+sessionVisibilityFilter+" ORDER BY started_at DESC LIMIT 1",
		directory, harness, string(network.MustRawJSON(link)), b.AccountID).Scan(&id)
	if errors.Is(err, sql.ErrNoRows) {
		info := session.SessionInfo{Directory: directory, Harness: harness, Name: name, Transport: "acp", CrewLink: link}
		tools := true
		if err := g.applyAgentDefaults(ctx, &info, &tools); err != nil {
			return info, err
		}
		info.CodeMode, info.ReplaceShell = true, true
		return g.startSession(ctx, actor, info, "")
	}
	if err != nil {
		return session.SessionInfo{}, err
	}
	info, err := session.StoredSession(ctx, g.store.Reader, id)
	if err != nil {
		return info, err
	}
	if !info.EndedAt.IsZero() {
		return g.resumeSession(session.WithActor(ctx, actor), id, "", "")
	}
	if !info.ClosedAt.IsZero() {
		return info, errors.New("crew chat is closing")
	}
	if !info.Tools {
		return info, errors.New("enable Agentpack tools in the crew chat to run another turn")
	}
	return info, nil
}

func crewPromptID(turn string, attempt int) string {
	return fmt.Sprintf("crew-%x", sha256.Sum256(fmt.Appendf(nil, "%s:%d", turn, attempt)))
}

func crewWorkerRequest(ctx context.Context, record network.WorkerRecord, method, path, operation string, body any) (int, error) {
	response, err := network.WorkerRequest(ctx, record, method, path, operation, bytes.NewReader(network.MustRawJSON(body)))
	if err != nil {
		return 0, err
	}
	response.Body.Close()
	return response.StatusCode, nil
}

func (g *Gateway) configureCrewModel(ctx context.Context, record network.WorkerRecord, want string) (string, error) {
	var raw string
	err := g.store.Reader.QueryRowContext(ctx, "SELECT json_extract(body,'$.payload') FROM conversation_events WHERE session_id=? AND kind='agent_configuration' ORDER BY seq DESC LIMIT 1", record.ID).Scan(&raw)
	if err != nil && !errors.Is(err, sql.ErrNoRows) {
		return "", err
	}
	var config struct {
		Options []struct {
			ID, Category string
			CurrentValue json.RawMessage
		} `json:"configOptions"`
	}
	if raw != "" {
		if err := json.Unmarshal([]byte(raw), &config); err != nil {
			return "", errors.New("decode crew chat configuration")
		}
	}
	for _, option := range config.Options {
		if option.Category != "model" && option.ID != "model" {
			continue
		}
		var current string
		_ = json.Unmarshal(option.CurrentValue, &current)
		if want == "" || current == want {
			return current, nil
		}
		choice := network.ConfigSelection{Key: option.ID, Value: network.MustRawJSON(want)}
		status, err := crewWorkerRequest(ctx, record, http.MethodPost, "/conversation/config", "", choice)
		if err != nil {
			return "", err
		}
		if status != http.StatusOK {
			return "", fmt.Errorf("crew chat rejected model selection: HTTP %d", status)
		}
		return want, nil
	}
	if want == "" {
		return "", nil
	}
	return "", errors.New("crew chat did not advertise a model option")
}

// A crew turn owns just the transcript segment following its queued prompt ID.
type crewChatReply struct {
	queueID          string
	started, between bool
	message          strings.Builder
	usage            runtimecrew.Usage
	failure          error
}

func (r *crewChatReply) apply(entry acp.LogEntry) (done bool) {
	if entry.Kind == "prompt" || entry.Kind == "dequeued_prompt" {
		var prompt struct {
			QueueID string `json:"queueId"`
			Reason  string
		}
		if json.Unmarshal(entry.Payload, &prompt) != nil || prompt.QueueID != r.queueID {
			return false
		}
		if entry.Kind == "prompt" {
			r.started = true
			return false
		}
		r.failure = errors.New("crew prompt was removed or failed before delivery")
		return true
	}
	if entry.Kind == "agent_exit" {
		r.failure = errors.New("crew chat agent exited before the prompt finished")
		return true
	}
	if !r.started {
		return false
	}
	if entry.Kind == "usage_update" {
		var occupancy struct {
			Used, Size *int64
			Subagent   string `json:"_subagent"`
		}
		if json.Unmarshal(entry.Payload, &occupancy) == nil && occupancy.Subagent == "" {
			if occupancy.Used != nil && occupancy.Size != nil && *occupancy.Used >= 0 && *occupancy.Size > 0 {
				r.usage.Used, r.usage.Size = occupancy.Used, occupancy.Size
			}
			if measured, ok := acp.ParseUsage(entry); ok && measured.CostTotalMicros >= 0 {
				cost := float64(measured.CostTotalMicros) / 1e6
				r.usage.Cost = &cost
			}
		}
		return false
	}
	item, ok := network.TranscriptItem(entry)
	if !ok || item.Subagent != "" {
		return false
	}
	switch item.Kind {
	case "message":
		if r.between {
			r.message.Reset()
		}
		r.between = false
		r.message.WriteString(item.Text[:min(len(item.Text), (64<<10)-r.message.Len())])
	case "thought", "tool":
		r.between = true
	case "turn_end":
		if measured, ok := acp.ParseUsage(entry); ok {
			if measured.InputTokens >= 0 {
				r.usage.Input = &measured.InputTokens
			}
			if measured.OutputTokens >= 0 {
				r.usage.Output = &measured.OutputTokens
			}
		}
		switch item.Text {
		case "end_turn", "completed":
		case "cancelled":
			r.failure = errors.New("crew ACP prompt cancelled")
		case "max_tokens":
			r.failure = errors.New("crew ACP prompt reached the token limit")
		case "max_turn_requests":
			r.failure = errors.New("crew ACP prompt reached the request limit")
		case "refusal":
			r.failure = errors.New("crew ACP prompt refused")
		default:
			r.failure = errors.New("crew ACP prompt failed")
		}
		return true
	}
	return false
}

// finalCrewReply rereads the turn: streamed message rows grow in place after they are first read.
func (g *Gateway) finalCrewReply(ctx context.Context, id, queueID string, from int64) crewChatReply {
	final := crewChatReply{queueID: queueID}
	for {
		last := from
		done, err := g.readCrewReply(ctx, id, &from, &final)
		if err != nil || done || from == last {
			return final
		}
	}
}

func (g *Gateway) readCrewReply(ctx context.Context, id string, cursor *int64, reply *crewChatReply) (bool, error) {
	// Drain in forward order so even a busy turn can't push the prompt out of the replay window.
	rows, err := g.store.Reader.QueryContext(ctx, "SELECT body FROM conversation_events WHERE session_id=? AND seq>? ORDER BY seq LIMIT 128", id, *cursor)
	if err != nil {
		return false, err
	}
	defer rows.Close()
	for rows.Next() {
		var raw string
		var entry acp.LogEntry
		if err := rows.Scan(&raw); err != nil {
			return false, err
		}
		if err := json.Unmarshal([]byte(raw), &entry); err != nil {
			return false, errors.New("decode crew chat transcript event")
		}
		*cursor = entry.Seq
		if reply.apply(entry) {
			return true, nil
		}
	}
	if err := rows.Close(); err != nil {
		return false, err
	}
	if err := rows.Err(); err != nil {
		return false, err
	}
	var ended, latest int64
	if err := g.store.Reader.QueryRowContext(ctx, "SELECT ended_at,last_seq FROM sessions WHERE id=?", id).Scan(&ended, &latest); err != nil {
		return false, err
	}
	if ended != 0 && *cursor >= latest {
		return false, errors.New("crew chat stopped before completing the prompt")
	}
	return false, nil
}

func (g *Gateway) stopCrewPrompt(ctx context.Context, record network.WorkerRecord, queueID string, cursor int64) error {
	ctx, stop := context.WithTimeout(context.WithoutCancel(ctx), 10*time.Second)
	defer stop()
	status, err := crewWorkerRequest(ctx, record, http.MethodDelete, "/conversation/queue/"+queueID, "", nil)
	if err == nil && status == http.StatusOK {
		return nil
	}
	// It may already have left the queue. Wait for its own prompt boundary before canceling.
	reply := crewChatReply{queueID: queueID}
	ticker := time.NewTicker(100 * time.Millisecond)
	defer ticker.Stop()
	canceled := false
	for ctx.Err() == nil {
		done, err := g.readCrewReply(ctx, record.ID, &cursor, &reply)
		if done {
			return nil
		}
		if err != nil {
			break
		}
		if reply.started && !canceled {
			status, err := crewWorkerRequest(ctx, record, http.MethodPost, "/conversation/cancel", "", nil)
			canceled = err == nil && status == http.StatusOK
		}
		select {
		case <-ctx.Done():
		case <-ticker.C:
		}
	}
	// A wedged adapter must release this turn before another attempt can use the chat.
	cleanup, end := context.WithTimeout(context.WithoutCancel(ctx), 10*time.Second)
	defer end()
	info, err := session.StoredSession(cleanup, g.store.Reader, record.ID)
	if err != nil || !info.EndedAt.IsZero() {
		return err
	}
	_, err = g.stopAndWait(cleanup, info)
	if err != nil {
		return fmt.Errorf("drain stopped crew prompt: %w", err)
	}
	return nil
}

// copyCrewImages puts a thread's attachments in the agent chat's blob store, where its prompt reads them.
func (g *Gateway) copyCrewImages(ctx context.Context, thread, sessionID string, images []runtimecrew.Image) error {
	from := runtimecrew.ThreadBlobDir(g.options.Home, thread)
	to := filepath.Join(g.options.Home, "network", "sessions", sessionID)
	for _, image := range images {
		data, err := network.ReadSessionBlob(from, image.Sha)
		if err != nil {
			return fmt.Errorf("read crew attachment: %w", err)
		}
		if _, err := network.StoreSessionBlob(to, data); err != nil {
			return fmt.Errorf("copy crew attachment: %w", err)
		}
		if err := network.AdvertiseBlob(ctx, g.store, sessionID, image.Sha, int64(len(data))); err != nil {
			return err
		}
	}
	return nil
}
