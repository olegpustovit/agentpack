package crew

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
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state"
)

// ChatRuntime runs Crew turns and relays replies using the gateway's session lifecycle.
type ChatRuntime struct {
	Store            *state.Store
	Home             string
	StartTimeout     time.Duration
	Start            func(context.Context, session.Actor, session.SessionInfo) (session.SessionInfo, error)
	Resume           func(context.Context, string, string, string) (session.SessionInfo, error)
	StopAndWait      func(context.Context, session.SessionInfo) (session.SessionInfo, error)
	WorkerRecord     func(context.Context, string) (network.WorkerRecord, error)
	SupportsCodeMode func(string) bool
	MachineNames     func(context.Context) (display, dns string)
}

func (g ChatRuntime) RunCrewTurn(ctx context.Context, agent state.CrewAgent, harness, model string, admit func(context.Context, string, string) (string, []runtimecrew.Image, error), binding runtimecrew.Binding) (out runtimecrew.Result, err error) {
	if err := g.Store.ValidateCrewBinding(ctx, binding); err != nil {
		return out, err
	}
	info, err := g.crewChat(ctx, binding, agent.Name, harness)
	if err != nil {
		return out, err
	}
	out.SessionID = info.ID
	// Startup has its own budget. The prompt runs until it finishes or Crew cancels it.
	ready, stopWaiting := context.WithTimeout(ctx, g.StartTimeout)
	defer stopWaiting()
	ticker := time.NewTicker(250 * time.Millisecond)
	defer ticker.Stop()
	var record network.WorkerRecord
	for {
		info, err = session.StoredSession(ready, g.Store.Reader, info.ID)
		if err != nil {
			return out, err
		}
		if !info.EndedAt.IsZero() {
			return out, errors.New("crew chat ended before accepting a prompt")
		}
		if info.ConversationState != "starting" {
			record, err = g.WorkerRecord(ready, info.ID)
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
	prompt = g.crewWhere(ctx) + prompt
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
	if err := g.Store.Reader.QueryRowContext(ctx, "SELECT last_seq FROM sessions WHERE id=?", info.ID).Scan(&cursor); err != nil {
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

// crewWhere tells a crew agent which machine its tools act on, so it does the work instead of handing it back.
func (g ChatRuntime) crewWhere(ctx context.Context) string {
	name, dns := g.MachineNames(ctx)
	where := fmt.Sprintf("%q", name)
	if dns != "" && dns != name {
		where += fmt.Sprintf(" (Tailscale name %q)", dns)
	}
	return "You run in an Agentpack code-mode chat on the machine " + where + ". In execute, tools.sh runs shell commands on this machine as the owner, " +
		"Agentpack tools take node to act on another mesh machine. Coordinate project work through the Build workflow below. " +
		"Use your tools for other work and ask the owner when you need their decision.\n\n"
}

func (g ChatRuntime) crewChat(ctx context.Context, b runtimecrew.Binding, name, harness string) (session.SessionInfo, error) {
	actor := session.BrowserActor("")
	actor.Account, actor.Incarnation = true, b.AccountID
	if err := g.Store.Reader.QueryRowContext(ctx, "SELECT email FROM users WHERE incarnation=? AND disabled=0 AND role='owner'", b.AccountID).Scan(&actor.User); err != nil {
		return session.SessionInfo{}, fmt.Errorf("resolve crew owner: %w", err)
	}
	if !g.SupportsCodeMode(harness) {
		return session.SessionInfo{}, errors.New("crew harness does not support code mode")
	}
	directory, err := EnsureWorkspace(g.Home, b.AgentID)
	if err != nil {
		return session.SessionInfo{}, fmt.Errorf("prepare crew workspace: %w", err)
	}
	link := &session.CrewLink{ThreadID: b.ThreadID, AgentID: b.AgentID, TurnChat: true}
	var id string
	// Resume only a chat that started; a failed start leaves a row without a native session.
	err = g.Store.Reader.QueryRowContext(ctx, "SELECT id FROM sessions WHERE node_id="+state.LocalNodeSQL+" AND directory=? AND harness=? AND crew_link=? AND archived_at=0 AND agent_session_id!=''"+" AND "+session.VisibleSessionSQL+" ORDER BY started_at DESC LIMIT 1",
		directory, harness, string(network.MustRawJSON(link)), b.AccountID).Scan(&id)
	if errors.Is(err, sql.ErrNoRows) {
		info := session.SessionInfo{Directory: directory, Harness: harness, Name: name, Transport: "acp", CrewLink: link}
		return g.Start(ctx, actor, info)
	}
	if err != nil {
		return session.SessionInfo{}, err
	}
	info, err := session.StoredSession(ctx, g.Store.Reader, id)
	if err != nil {
		return info, err
	}
	if !info.EndedAt.IsZero() {
		return g.Resume(session.WithActor(ctx, actor), id, "", "")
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

func (g ChatRuntime) configureCrewModel(ctx context.Context, record network.WorkerRecord, want string) (string, error) {
	var raw string
	err := g.Store.Reader.QueryRowContext(ctx, "SELECT json_extract(body,'$.payload') FROM conversation_events WHERE session_id=? AND kind='agent_configuration' ORDER BY seq DESC LIMIT 1", record.ID).Scan(&raw)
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
func (g ChatRuntime) finalCrewReply(ctx context.Context, id, queueID string, from int64) crewChatReply {
	final := crewChatReply{queueID: queueID}
	for {
		last := from
		done, err := g.readCrewReply(ctx, id, &from, &final)
		if err != nil || done || from == last {
			return final
		}
	}
}

func (g ChatRuntime) readCrewReply(ctx context.Context, id string, cursor *int64, reply *crewChatReply) (bool, error) {
	// Drain in forward order so even a busy turn can't push the prompt out of the replay window.
	rows, err := g.Store.Reader.QueryContext(ctx, "SELECT body FROM conversation_events WHERE session_id=? AND seq>? ORDER BY seq LIMIT 128", id, *cursor)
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
	if err := g.Store.Reader.QueryRowContext(ctx, "SELECT ended_at,last_seq FROM sessions WHERE id=?", id).Scan(&ended, &latest); err != nil {
		return false, err
	}
	if ended != 0 && *cursor >= latest {
		return false, errors.New("crew chat stopped before completing the prompt")
	}
	return false, nil
}

func (g ChatRuntime) stopCrewPrompt(ctx context.Context, record network.WorkerRecord, queueID string, cursor int64) error {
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
	info, err := session.StoredSession(cleanup, g.Store.Reader, record.ID)
	if err != nil || !info.EndedAt.IsZero() {
		return err
	}
	_, err = g.StopAndWait(cleanup, info)
	if err != nil {
		return fmt.Errorf("drain stopped crew prompt: %w", err)
	}
	return nil
}

// copyCrewImages puts a thread's attachments in the agent chat's blob store, where its prompt reads them.
func (g ChatRuntime) copyCrewImages(ctx context.Context, thread, sessionID string, images []runtimecrew.Image) error {
	from := runtimecrew.ThreadBlobDir(g.Home, thread)
	to := filepath.Join(g.Home, "network", "sessions", sessionID)
	for _, image := range images {
		data, err := network.ReadSessionBlob(from, image.Sha)
		if err != nil {
			return fmt.Errorf("read crew attachment: %w", err)
		}
		if _, err := network.StoreSessionBlob(to, data); err != nil {
			return fmt.Errorf("copy crew attachment: %w", err)
		}
		if err := network.AdvertiseBlob(ctx, g.Store, sessionID, image.Sha, int64(len(data))); err != nil {
			return err
		}
	}
	return nil
}

// crewRelayLookback is how far back a crew chat is reread when the gateway first sees it; op IDs make rereads idempotent.
const crewRelayLookback = 2000

// RunRelay posts what a crew turn chat says when it wakes on its own, such as after a helper replies, to its thread.
func (g ChatRuntime) RunRelay(ctx context.Context, every time.Duration) {
	seen := map[string]int64{}
	ticker := time.NewTicker(every)
	defer ticker.Stop()
	for {
		if err := g.relayCrewWakesOnce(ctx, seen); err != nil && ctx.Err() == nil {
			_, event := obs.Start(ctx, "crew", "relay_wakes")
			event.Fail(err)
			event.End()
		}
		select {
		case <-ctx.Done():
			return
		case <-ticker.C:
		}
	}
}

func (g ChatRuntime) relayCrewWakesOnce(ctx context.Context, seen map[string]int64) error {
	type chat struct {
		id, link string
		last     int64
	}
	var chats []chat
	rows, err := g.Store.Reader.QueryContext(ctx, "SELECT id,crew_link,last_seq FROM sessions WHERE node_id="+state.LocalNodeSQL+" AND crew_link<>'' AND archived_at=0")
	if err != nil {
		return err
	}
	for rows.Next() {
		var c chat
		if err := rows.Scan(&c.id, &c.link, &c.last); err != nil {
			rows.Close()
			return err
		}
		chats = append(chats, c)
	}
	rows.Close()
	if err := rows.Err(); err != nil {
		return err
	}
	for _, c := range chats {
		var link session.CrewLink
		if json.Unmarshal([]byte(c.link), &link) != nil || !link.TurnChat {
			continue
		}
		from, ok := seen[c.id]
		if !ok {
			from = max(0, c.last-crewRelayLookback)
		}
		if c.last <= from {
			seen[c.id] = from
			continue
		}
		next, err := g.relayCrewChat(ctx, c.id, link, from)
		if err != nil {
			return err
		}
		seen[c.id] = next
	}
	return nil
}

// relayCrewChat posts each finished turn after from that a crew prompt did not start, and returns where to resume:
// before an unfinished one, so its reply is read whole once it ends, and before an unfinished crew turn, so a
// prompt steered into it is still recognized after the next read.
func (g ChatRuntime) relayCrewChat(ctx context.Context, id string, link session.CrewLink, from int64) (int64, error) {
	const page = 512
	var reply, crewTurn *crewChatReply
	var promptSeq int64
	resume, cursor := from, from
	for {
		rows, err := g.Store.Reader.QueryContext(ctx, "SELECT body FROM conversation_events WHERE session_id=? AND seq>? ORDER BY seq LIMIT ?", id, cursor, page)
		if err != nil {
			return resume, err
		}
		var entries []acp.LogEntry
		for rows.Next() {
			var raw string
			var entry acp.LogEntry
			if err := rows.Scan(&raw); err != nil {
				rows.Close()
				return resume, err
			}
			if json.Unmarshal([]byte(raw), &entry) == nil {
				entries = append(entries, entry)
			}
		}
		rows.Close()
		if err := rows.Err(); err != nil {
			return resume, err
		}
		for _, entry := range entries {
			cursor = entry.Seq
			if entry.Kind == "prompt" {
				var prompt struct {
					QueueID string `json:"queueId"`
				}
				_ = json.Unmarshal(entry.Payload, &prompt)
				switch {
				case strings.HasPrefix(prompt.QueueID, "crew-"):
					reply, crewTurn = nil, &crewChatReply{queueID: prompt.QueueID}
				case crewTurn == nil:
					reply, promptSeq = &crewChatReply{queueID: prompt.QueueID}, entry.Seq
				} // A prompt steered into a running crew turn shares that turn's reply, which the turn posts.
			}
			if crewTurn != nil && crewTurn.apply(entry) {
				crewTurn = nil
			}
			if reply != nil && reply.apply(entry) {
				if err := g.postCrewWake(ctx, id, link, promptSeq, reply); err != nil {
					return resume, err
				}
				reply = nil
			}
			if reply == nil && crewTurn == nil {
				resume = entry.Seq
			}
		}
		if len(entries) < page {
			return resume, nil
		}
	}
}

func (g ChatRuntime) postCrewWake(ctx context.Context, id string, link session.CrewLink, promptSeq int64, reply *crewChatReply) error {
	text := strings.TrimSpace(strings.ToValidUTF8(reply.message.String(), "�"))
	if reply.failure != nil || text == "" {
		return nil
	}
	var account string
	if err := g.Store.Reader.QueryRowContext(ctx, "SELECT account FROM crew_threads WHERE id=?", link.ThreadID).Scan(&account); err != nil {
		if errors.Is(err, sql.ErrNoRows) {
			return nil
		}
		return err
	}
	text = text[:min(len(text), 32<<10)]
	_, err := g.Store.AppendItem(ctx, account, state.CrewItem{ThreadID: link.ThreadID, AuthorKind: "agent", AuthorID: link.AgentID, Kind: "message",
		Body: network.MustRawJSON(map[string]string{"text": strings.ToValidUTF8(text, "")}), OpID: fmt.Sprintf("wake:%s:%d", id, promptSeq)})
	// A thread that moved, closed or dropped the agent keeps the reply in the chat only.
	if errors.Is(err, state.ErrCrewNotFound) || errors.Is(err, state.ErrCrewConflict) || errors.Is(err, state.ErrCrewThreadOffline) {
		return nil
	}
	return err
}
