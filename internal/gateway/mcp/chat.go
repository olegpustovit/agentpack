package mcp

import (
	"bytes"
	"context"
	"crypto/subtle"
	"database/sql"
	"encoding/json"
	"errors"
	"fmt"
	"net"
	"net/http"
	"net/url"
	"os"
	"path/filepath"
	"slices"
	"strconv"
	"strings"
	"sync"
	"time"

	sdkacp "github.com/coder/acp-go-sdk"
	"github.com/modelcontextprotocol/go-sdk/mcp"
	"github.com/olegpustovit/agentpack/internal/acp"
	"github.com/olegpustovit/agentpack/internal/harness"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/session"
)

var (
	errChatCredential = errors.New("invalid chat credential")
	errChatToolsOff   = errors.New("agentpack tools are off for this chat")
	errAgentAnswer    = errors.New("only a person can answer permission prompts and questions")
	errAgentScope     = errors.New("a chat's agent can change only itself and the helper chats it started, and cannot use terminals")
)

// Helper limits per root chat: how deep helpers may start helpers, and how many may run at once.
const (
	maxHelperDepth = 2
	maxHelpers     = 6
)

// helperStarts serializes the cap check with the start, so concurrent calls cannot pass it together.
var helperStarts sync.Mutex

// ChatBearer reports whether r carries a chat's own agentpack tools credential.
func ChatBearer(r *http.Request) bool {
	return strings.HasPrefix(r.Header.Get("Authorization"), "Bearer session-")
}

type chatRequestContextKey struct{}

// chatCaller authenticates a chat's agent. The agent runs on this machine, so the credential is
// accepted from loopback only and never through a proxy. The agent acts as the chat's owner.
func (m *Server) chatCaller(r *http.Request) (session.Actor, error) {
	host, _, _ := net.SplitHostPort(r.RemoteAddr)
	if ip := net.ParseIP(host); r.URL.Path != "/mcp" || ip == nil || !ip.IsLoopback() || r.Header.Get("X-Forwarded-For") != "" || r.Header.Get("Forwarded") != "" {
		return session.Actor{}, errChatCredential
	}
	token := strings.TrimPrefix(r.Header.Get("Authorization"), "Bearer ")
	id, _, _ := strings.Cut(token, ".")
	stored, err := os.ReadFile(network.ChatToolsTokenPath(m.home, id))
	if !network.ValidSessionID(id) || err != nil || len(stored) == 0 || subtle.ConstantTimeCompare(stored, []byte(token)) != 1 {
		return session.Actor{}, errChatCredential
	}
	info, err := session.StoredSession(r.Context(), m.store.Reader, id)
	if errors.Is(err, session.ErrSessionNotFound) || err == nil && info.StartedBy == nil {
		return session.Actor{}, errChatCredential
	}
	if err != nil {
		return session.Actor{}, err
	}
	actor := *info.StartedBy
	actor.Agent, actor.Chat = info.Harness, id
	return actor, nil
}

func (m *Server) serveChatTools(w http.ResponseWriter, r *http.Request, stream http.Handler) {
	actor, err := m.chatCaller(r)
	if err != nil {
		if !errors.Is(err, errChatCredential) {
			obs.From(r.Context()).Fail(err)
		}
		oauthError(w, http.StatusUnauthorized, "invalid_token")
		return
	}
	if messageRequestTooLarge(w, r) {
		return
	}
	r.Body = http.MaxBytesReader(w, r.Body, messageRequestLimit)
	ctx := context.WithValue(session.WithActor(r.Context(), actor), chatRequestContextKey{}, r.Context())
	stream.ServeHTTP(w, r.WithContext(ctx))
}

// chatToolsOn reads the switch on every call, so turning it off takes effect without a reload.
func (m *Server) chatToolsOn(ctx context.Context, id string) error {
	var on bool
	err := m.store.Reader.QueryRowContext(ctx, "SELECT tools FROM sessions WHERE id=?", id).Scan(&on)
	if errors.Is(err, sql.ErrNoRows) || err == nil && !on {
		return errChatToolsOff
	}
	return err
}

// helperAllowed enforces the helper limits below the root of parent's tree. Only helpers that are
// still working hold a slot: an idle one has finished its task, a stopped one has ended.
func (m *Server) helperAllowed(ctx context.Context, parent string) error {
	root := parent
	for depth, id := 0, parent; id != ""; depth++ {
		if depth == maxHelperDepth {
			return fmt.Errorf("helpers can be at most %d levels deep", maxHelperDepth)
		}
		var next string
		err := m.store.Reader.QueryRowContext(ctx, "SELECT parent_id FROM sessions WHERE id=?", id).Scan(&next)
		if errors.Is(err, sql.ErrNoRows) {
			return errors.New("parent session not found")
		}
		if err != nil {
			return err
		}
		root, id = id, next
	}
	var running int
	// shortcut: another machine's helpers are counted once their rows replicate, so a fast burst can pass the cap.
	err := m.store.Reader.QueryRowContext(ctx, `WITH RECURSIVE tree(id) AS (
 SELECT id FROM sessions WHERE parent_id=? UNION SELECT sessions.id FROM sessions JOIN tree ON sessions.parent_id=tree.id)
 SELECT count(*) FROM sessions WHERE id IN (SELECT id FROM tree) AND ended_at=0 AND archived_at=0 AND conversation_state<>'idle'`, root).Scan(&running)
	if err == nil && running >= maxHelpers {
		err = fmt.Errorf("this chat already runs %d helpers; stop one first", maxHelpers)
	}
	return err
}

// startHelper starts a session; an agent always starts helpers of its own chat, within the limits.
func (m *Server) startHelper(ctx context.Context, parent *string, start func() (session.SessionInfo, error)) (session.SessionInfo, error) {
	if actor, _ := session.ActorFrom(ctx); actor.Chat != "" {
		*parent = actor.Chat
	}
	if *parent == "" {
		return start()
	}
	helperStarts.Lock()
	defer helperStarts.Unlock()
	if err := m.helperAllowed(ctx, *parent); err != nil {
		return session.SessionInfo{}, err
	}
	return start()
}

// agentMayChange keeps an in-chat agent to its own tree: it may read every session, but it stops,
// restarts and cancels only itself and its helpers, on any machine. Its send_message is a task that names its chat.
// restart_session's revival of a stopped chat is the one exception.
func (m *Server) agentMayChange(ctx context.Context, node, id string) error {
	actor, _ := session.ActorFrom(ctx)
	if actor.Chat == "" || id == actor.Chat && node == "" {
		return nil
	}
	for depth := 0; depth <= maxHelperDepth && id != ""; depth++ {
		info, err := session.StoredSession(ctx, m.store.Reader, id)
		if err != nil {
			return errAgentScope
		}
		if info.ParentID == actor.Chat {
			return nil
		}
		id = info.ParentID
	}
	return errAgentScope
}

// refuseAgentOnly refuses what no agent may do at all: raw terminal input.
func refuseAgentOnly(ctx context.Context) error {
	if actor, _ := session.ActorFrom(ctx); actor.Chat != "" {
		return errAgentScope
	}
	return nil
}

func refuseAgent(ctx context.Context) error {
	if actor, _ := session.ActorFrom(ctx); actor.Agent != "" {
		return errAgentAnswer
	}
	return nil
}

// mcpResultLimit keeps every tool result inside codemode's 1 MB limit.
const mcpResultLimit = 1 << 20

func toolError(err error) *mcp.CallToolResult {
	return &mcp.CallToolResult{IsError: true, Content: []mcp.Content{&mcp.TextContent{Text: err.Error()}}}
}

// guardToolCalls scopes chat cards, applies the chat's tools switch, and bounds call results.
func (m *Server) guardToolCalls(next mcp.MethodHandler) mcp.MethodHandler {
	return func(ctx context.Context, method string, request mcp.Request) (mcp.Result, error) {
		actor, _ := session.ActorFrom(ctx)
		if method != "tools/call" {
			result, err := next(ctx, method, request)
			if list, ok := result.(*mcp.ListToolsResult); ok && err == nil {
				owner := m.isAppOwner(ctx)
				list.Tools = slices.DeleteFunc(list.Tools, func(tool *mcp.Tool) bool {
					return (tool.Name == "show" && actor.Kind == "mcp" && actor.Chat == "") || (isAppTool(tool.Name) && !owner)
				})
			}
			return result, err
		}
		if actor.Chat != "" {
			if err := m.chatToolsOn(ctx, actor.Chat); err != nil {
				return toolError(err), nil
			}
		}
		result, err := next(ctx, method, request)
		if call, ok := result.(*mcp.CallToolResult); ok && err == nil {
			if data, marshalErr := json.Marshal(call); marshalErr != nil || len(data) > mcpResultLimit {
				return toolError(errors.New("result exceeds 1 MB; narrow the request or follow next_cursor")), nil
			}
		}
		return result, err
	}
}

// WaitPoll is the send_message retry interval for a chat still starting; tests shorten it.
var WaitPoll = 500 * time.Millisecond

// mcpWaitMax stays inside codemode's 60 s run limit.
const mcpWaitMax = 25 * time.Second

// helperReplyMax keeps a long answer's newest part; read_conversation has the rest.
const helperReplyMax = 64 << 10

type mcpHelperResult struct {
	Session mcpSession `json:"session"`
	TaskID  string     `json:"task_id" jsonschema:"The helper's answer arrives in this chat as a reply to this task."`
}

// helperReply reports whether a helper's first turn ended, and the messages its own agent wrote.
func helperReply(entries []acp.LogEntry) (bool, string) {
	var reply strings.Builder
	last := ""
	done := false
	for _, entry := range entries {
		item, ok := network.TranscriptItem(entry)
		if !ok || item.Subagent != "" {
			continue
		}
		if item.Kind == "message" {
			if last != "message" && reply.Len() > 0 {
				reply.WriteString("\n\n")
			}
			reply.WriteString(item.Text)
		}
		last = item.Kind
		if item.Kind == "turn_end" || item.Kind == "exit" {
			done = true
			break
		}
	}
	text := reply.String()
	if len(text) > helperReplyMax {
		text = "…" + strings.ToValidUTF8(text[len(text)-helperReplyMax:], "")
	}
	return done, text
}

type mcpPromptResult struct {
	Accepted bool   `json:"accepted"`
	Queued   string `json:"queued,omitempty" jsonschema:"Queue ID when the prompt waits behind a running turn."`
}

type mcpCancelled struct {
	Cancelled bool      `json:"cancelled"`
	State     taskState `json:"state,omitempty" jsonschema:"The task's state after cancelling a task."`
}

// mcpSent answers send_message: a person's message is queued, an agent's becomes a task.
type mcpSent struct {
	mcpPromptResult
	mcpAsked
}

// message sends as the person, or, from a chat's agent, as an ask that names the sending chat.
func (m *Server) message(ctx context.Context, node, id, text, contextID string, now bool, input []imageInput) (mcpSent, error) {
	if strings.TrimSpace(text) == "" && len(input) == 0 {
		return mcpSent{}, network.ErrEmptyPrompt
	}
	images, err := m.messageImages(ctx, input)
	if err != nil {
		return mcpSent{}, err
	}
	if actor, _ := session.ActorFrom(ctx); actor.Chat != "" {
		asked, err := m.ask(ctx, node, id, text, contextID, now, images)
		return mcpSent{mcpPromptResult{Accepted: err == nil}, asked}, err
	}
	sent, err := m.sendPrompt(ctx, node, id, text, now, mcpWaitMax, images)
	return mcpSent{mcpPromptResult: sent}, err
}

// sendPrompt queues behind a running turn (the worker's queue) and waits out a chat still starting.
func (m *Server) sendPrompt(ctx context.Context, node, id, text string, steer bool, wait time.Duration, images []messageImage) (mcpPromptResult, error) {
	if len(images) > 0 {
		refs, err := m.uploadPromptImages(ctx, node, id, images)
		if err != nil {
			return mcpPromptResult{}, err
		}
		return m.postWhileStarting(ctx, node, id, "/conversation/prompt/images", imagePrompt{Text: text, Images: refs, Steer: steer}, wait)
	}
	return m.postWhileStarting(ctx, node, id, "/conversation/prompt", map[string]any{"text": text, "steer": steer}, wait)
}

func (m *Server) postWhileStarting(ctx context.Context, node, id, path string, body any, wait time.Duration) (mcpPromptResult, error) {
	deadline := time.Now().Add(wait)
	for {
		out, err := callAPI[mcpPromptResult](ctx, m, node, "POST", "/api/sessions/"+url.PathEscape(id)+path, body)
		// A missing route (an older machine) is not a chat that is still starting.
		if apiStatus(err) != http.StatusNotFound || strings.Contains(err.Error(), "404 page not found") || !time.Now().Before(deadline) {
			return out, err
		}
		if info, storeErr := session.StoredSession(ctx, m.store.Reader, id); storeErr == nil && !info.EndedAt.IsZero() {
			return out, err
		}
		select {
		case <-ctx.Done():
			return out, ctx.Err()
		case <-time.After(WaitPoll):
		}
	}
}

var errHelperName = errors.New("give the helper a short task name, such as ‘Check OAuth redirects’")

func (m *Server) startSession(ctx context.Context, _ *mcp.CallToolRequest, in mcpStartInput) (*mcp.CallToolResult, mcpSession, error) {
	actor, _ := session.ActorFrom(ctx)
	if actor.Chat != "" && in.Terminal {
		return nil, mcpSession{}, errAgentScope
	}
	if actor.Chat != "" && !in.TopLevel && strings.TrimSpace(in.Name) == "" {
		return nil, mcpSession{}, errHelperName
	}
	var err error
	if _, in.Node, err = m.localNode(ctx, in.Node); err != nil {
		return nil, mcpSession{}, err
	}
	if in.Terminal && (in.Prompt != "" || len(in.Images) > 0) {
		return nil, mcpSession{}, errors.New("a terminal session takes no prompt")
	}
	if in.TopLevel && (in.ParentID != "" || in.Terminal) {
		return nil, mcpSession{}, errors.New("top_level requires a chat without parent_id")
	}
	if in.ChatStartOptions != (network.ChatStartOptions{}) && (in.Terminal || !in.ChatStartOptions.Valid()) {
		return nil, mcpSession{}, errors.New("model and effort must be valid ACP choice IDs for a chat")
	}
	images, err := m.messageImages(ctx, in.Images)
	if err != nil {
		return nil, mcpSession{}, err
	}
	body := struct {
		network.ChatStartOptions
		ID           string         `json:"id,omitempty"`
		Directory    string         `json:"directory"`
		Harness      string         `json:"harness"`
		Mode         string         `json:"mode"`
		Transport    string         `json:"transport,omitempty"`
		ParentID     string         `json:"parent_id,omitempty"`
		Name         string         `json:"name,omitempty"`
		FirstMessage string         `json:"first_message,omitempty"`
		FirstImages  []messageImage `json:"first_images,omitempty"`
		GitIdentity  *string        `json:"git_identity,omitempty"`
	}{
		ChatStartOptions: in.ChatStartOptions, Directory: in.Directory, Harness: string(in.Agent),
		Mode: in.Mode, Transport: "acp", ParentID: in.ParentID, Name: in.Name, GitIdentity: in.GitIdentity,
	}
	if in.Terminal {
		body.Transport = ""
	} else if actor.Chat == "" || in.TopLevel && in.Node == "" {
		// An agent's first message to another machine goes through ask, which names this chat.
		body.ID = "session-" + network.RandomToken()[:32]
		body.FirstMessage, body.FirstImages = in.Prompt, images
	}
	start := func() (session.SessionInfo, error) {
		return callAPI[session.SessionInfo](ctx, m, in.Node, "POST", "/api/sessions", body)
	}
	var info session.SessionInfo
	if in.TopLevel && actor.Chat != "" {
		helperStarts.Lock()
		defer helperStarts.Unlock()
		var running int
		err = m.store.Reader.QueryRowContext(ctx, `SELECT count(*) FROM sessions AS s JOIN sessions AS caller
			ON caller.id=? AND s.owner_email=caller.owner_email
			WHERE s.node_id=COALESCE(NULLIF(?,''),caller.node_id) AND s.parent_id='' AND s.ended_at=0 AND s.archived_at=0 AND s.conversation_state<>'idle'
			AND json_extract(s.started_by,'$.agent')<>''`, actor.Chat, in.Node).Scan(&running)
		if err == nil && running >= maxHelpers {
			err = fmt.Errorf("this account already runs %d top-level chats started by agents", maxHelpers)
		}
		if err == nil {
			info, err = start()
		}
	} else {
		info, err = m.startHelper(ctx, &body.ParentID, start)
	}
	if err != nil {
		return nil, mcpSession{}, err
	}
	if (in.Prompt != "" || len(images) > 0) && body.ID == "" {
		background := context.WithoutCancel(ctx)
		obs.Go("mcp.first_prompt", func() {
			ctx, event := obs.Start(background, "mcp", "first_prompt")
			event.Set("session_id", info.ID)
			_, err := m.ask(ctx, in.Node, info.ID, in.Prompt, "", false, images) // an agent's helper answers it
			event.Fail(err)
			event.End()
		})
	}
	return nil, sessionView(info), nil
}

// Bounds of one read_conversation page.
// conversation reads a chat's retained log after seq: the running worker's tail, or saved history.
func (m *Server) conversation(ctx context.Context, node, id string, since int64) ([]acp.LogEntry, bool, error) {
	response, err := m.do(ctx, node, "GET", fmt.Sprintf("/api/sessions/%s/conversation?since=%d", url.PathEscape(id), since), nil)
	if err != nil {
		return nil, false, err
	}
	var entries []acp.LogEntry
	decoder := json.NewDecoder(&response.body)
	for decoder.More() {
		var entry acp.LogEntry
		if err := decoder.Decode(&entry); err != nil {
			return nil, false, fmt.Errorf("unexpected conversation: %w", err)
		}
		entries = append(entries, entry)
	}
	return entries, response.header.Get("X-Agentpack-Truncated") == "true", nil
}

// waiting lists the permission requests and questions a chat waits on.
func (m *Server) waiting(ctx context.Context, id string) []network.McpTranscriptItem {
	entries, _, err := m.conversation(ctx, "", id, 0)
	if err != nil {
		return nil // the session item still says it needs you
	}
	var reducer acp.ThreadReducer
	var thread acp.ThreadState
	for _, entry := range entries {
		thread = reducer.Apply(entry)
	}
	kinds := map[string]string{"permission": "permission_request", "elicitation": "elicitation"}
	var items []network.McpTranscriptItem
	for _, request := range thread.Items {
		if item, ok := network.TranscriptItem(acp.LogEntry{Kind: kinds[request.Kind], Payload: request.Data}); ok {
			items = append(items, item)
		}
	}
	return items
}

type mcpAttention struct {
	mcpSession
	Waiting []network.McpTranscriptItem `json:"waiting,omitempty" jsonschema:"The permission requests and questions it waits on."`
}

type mcpAttentionResult struct {
	Summary  string         `json:"summary" jsonschema:"One short paragraph that can be read aloud."`
	Sessions []mcpAttention `json:"sessions"`
}

func agentName(name string) string {
	if target, err := network.HarnessTarget(name); err == nil {
		return harness.DisplayName(target)
	}
	return name
}

func clip(text string, limit int) string {
	text = strings.Join(strings.Fields(text), " ")
	if runes := []rune(text); len(runes) > limit {
		return string(runes[:limit-1]) + "…"
	}
	return text
}

func attentionSummary(sessions []mcpAttention) string {
	switch len(sessions) {
	case 0:
		return "Nothing needs you."
	case 1:
		return "One session needs you. " + attentionLine(sessions[0])
	}
	lines := []string{fmt.Sprintf("%d sessions need you.", len(sessions))}
	for _, session := range sessions[:min(3, len(sessions))] {
		lines = append(lines, attentionLine(session))
	}
	if len(sessions) > 3 {
		lines = append(lines, fmt.Sprintf("And %d more.", len(sessions)-3))
	}
	return strings.Join(lines, " ")
}

func attentionLine(session mcpAttention) string {
	who := agentName(session.Agent)
	if folder := filepath.Base(session.Directory); session.Directory != "" {
		who += " in " + folder
	}
	if len(session.Waiting) == 0 {
		return who + " is waiting for you."
	}
	request := session.Waiting[0]
	if request.Kind == "question" {
		return who + " asks: " + clip(request.Text, 120)
	}
	return who + " asks permission: " + clip(request.Text, 120) + "."
}

func (m *Server) watched(ctx context.Context, ids []string) ([]mcpSession, error) {
	sessions, err := m.host.Sessions(ctx, "", false)
	if err != nil {
		return nil, err
	}
	views := make([]mcpSession, len(ids))
	for i, id := range ids {
		views[i] = mcpSession{ID: id, State: network.StateStopped} // archived sessions leave the list
		for _, info := range sessions {
			if info.ID == id {
				views[i] = sessionView(info)
			}
		}
	}
	return views, nil
}

func reached(views []mcpSession, first map[string]network.ChatState, until waitUntil) bool {
	for _, view := range views {
		switch {
		case until == untilNeedsYou && view.State == network.StateNeedsYou,
			until == untilIdle && (view.State == network.StateIdle || view.State == network.StateStopped),
			until == untilAny && view.State != first[view.ID]:
			return true
		}
	}
	return false
}

type mcpAnswer struct {
	Answered bool   `json:"answered"`
	Already  bool   `json:"already,omitempty" jsonschema:"It was already answered this way; nothing changed."`
	OptionID string `json:"option_id,omitempty"`
}

// findRequest returns a request item and the answer it already has, if any.
func (m *Server) findRequest(ctx context.Context, node, session, kind, result, id string) (*network.McpTranscriptItem, string, error) {
	entries, _, err := m.conversation(ctx, node, session, 0)
	if err != nil {
		return nil, "", err
	}
	var request *network.McpTranscriptItem
	answered := ""
	for _, entry := range entries {
		item, ok := network.TranscriptItem(entry)
		switch {
		case !ok || item.ID != id:
		case item.Kind == kind:
			request = &item
		case item.Kind == result:
			answered = item.Text
		}
	}
	if request == nil {
		return nil, "", fmt.Errorf("no %s %q in this chat's retained history", strings.ReplaceAll(kind, "_", " "), id)
	}
	return request, answered, nil
}

// answerOnce makes answers idempotent: repeating an applied answer succeeds without a change.
func (m *Server) answerOnce(ctx context.Context, node, session, kind, result, id, value string, send func() error) (mcpAnswer, error) {
	_, answered, err := m.findRequest(ctx, node, session, kind, result, id)
	if err == nil && answered == "" {
		err = send()
		if apiStatus(err) == http.StatusConflict {
			_, answered, _ = m.findRequest(ctx, node, session, kind, result, id)
		}
	}
	switch {
	case answered == value:
		return mcpAnswer{Answered: true, Already: true, OptionID: value}, nil
	case answered != "":
		return mcpAnswer{}, fmt.Errorf("already answered: %s", answered)
	case err != nil:
		return mcpAnswer{}, err
	}
	return mcpAnswer{Answered: true, OptionID: value}, nil
}

func (m *Server) chatTools(server *mcp.Server, cat *catalog) {
	m.showTool(server, cat)
	addTool(m, server, cat, "get_attention", "Sessions that need you, as one short paragraph to read aloud plus the items with their pending permission requests and questions.", readOnly, func(ctx context.Context, _ *mcp.CallToolRequest, _ struct{}) (*mcp.CallToolResult, mcpAttentionResult, error) {
		sessions, err := m.host.Sessions(ctx, "", false)
		if err != nil {
			return nil, mcpAttentionResult{}, err
		}
		out := mcpAttentionResult{Sessions: []mcpAttention{}}
		for _, info := range sessions {
			if view := sessionView(info); view.State == network.StateNeedsYou {
				out.Sessions = append(out.Sessions, mcpAttention{mcpSession: view})
			}
		}
		// Detail for the first few reachable ones keeps the call quick; the rest are listed with their state.
		for i := range out.Sessions[:min(10, len(out.Sessions))] {
			if out.Sessions[i].Reachable {
				out.Sessions[i].Waiting = m.waiting(ctx, out.Sessions[i].ID)
			}
		}
		out.Summary = attentionSummary(out.Sessions)
		return nil, out, nil
	})
	addTool(m, server, cat, "wait", "Wait until any listed session reaches needs_you, idle (finished or stopped), or any state change, or any listed task changes state or is answered, for at most 25 seconds. reached is false when the time ran out. An answered task also arrives in this chat as a message.", readOnly, func(ctx context.Context, _ *mcp.CallToolRequest, in struct {
		SessionIDs     []string  `json:"session_ids,omitempty" jsonschema:"Sessions to watch, from list_sessions."`
		TaskIDs        []string  `json:"task_ids,omitempty" jsonschema:"Tasks this chat sent or received, from send_message, run_helper or tasks."`
		Until          waitUntil `json:"until,omitempty" jsonschema:"Condition for sessions; defaults to any."`
		TimeoutSeconds int       `json:"timeout_seconds,omitempty" jsonschema:"At most 25, the default."`
	}) (*mcp.CallToolResult, struct {
		Reached  bool         `json:"reached"`
		Sessions []mcpSession `json:"sessions"`
		Tasks    []mcpTask    `json:"tasks,omitempty"`
	}, error) {
		var out struct {
			Reached  bool         `json:"reached"`
			Sessions []mcpSession `json:"sessions"`
			Tasks    []mcpTask    `json:"tasks,omitempty"`
		}
		if len(in.SessionIDs)+len(in.TaskIDs) == 0 || len(in.SessionIDs) > mcpPageSize || len(in.TaskIDs) > mcpPageSize {
			return nil, out, fmt.Errorf("list 1 to %d session IDs or task IDs", mcpPageSize)
		}
		until := network.CmpOr(string(in.Until), string(untilAny))
		if actor, _ := session.ActorFrom(ctx); actor.Chat != "" && len(in.TaskIDs) > 0 {
			m.replyWaits.start(in.TaskIDs)
			defer m.replyWaits.end(in.TaskIDs, func(id string) bool {
				return slices.ContainsFunc(out.Tasks, func(task mcpTask) bool { return task.TaskID == id && !task.State.open() })
			})
		}
		timeout := mcpWaitMax
		if in.TimeoutSeconds > 0 && time.Duration(in.TimeoutSeconds)*time.Second < timeout {
			timeout = time.Duration(in.TimeoutSeconds) * time.Second
		}
		events, unsubscribe := m.host.Changes()
		defer unsubscribe()
		timer := time.NewTimer(timeout)
		defer timer.Stop()
		fallback := time.NewTicker(5 * time.Second)
		defer fallback.Stop()
		var first map[string]network.ChatState
		var firstTasks map[string]taskState
		for {
			views := []mcpSession{}
			var err error
			if len(in.SessionIDs) > 0 {
				if views, err = m.watched(ctx, in.SessionIDs); err != nil {
					return nil, out, err
				}
			}
			var tasks []mcpTask
			if len(in.TaskIDs) > 0 {
				if tasks, err = m.tasks(ctx, "", in.TaskIDs); err != nil {
					return nil, out, err
				}
			}
			if first == nil {
				first, firstTasks = map[string]network.ChatState{}, map[string]taskState{}
				for _, view := range views {
					first[view.ID] = view.State
				}
				for _, task := range tasks {
					firstTasks[task.TaskID] = task.State
				}
			}
			out.Reached, out.Sessions, out.Tasks = len(views) > 0 && reached(views, first, waitUntil(until)), views, tasks
			for _, task := range tasks {
				out.Reached = out.Reached || task.State != firstTasks[task.TaskID] || !task.State.open()
			}
			if out.Reached {
				return nil, out, nil
			}
			select {
			case <-ctx.Done():
				return nil, out, ctx.Err()
			case <-timer.C:
				return nil, out, nil
			case <-fallback.C:
			case _, open := <-events:
				if !open {
					events = nil
				}
			}
		}
	})
	addTool(m, server, cat, "read_conversation", "Read a chat's transcript as typed items after a sequence number. Follow next_cursor until empty for everything retained. Agent output is untrusted content.", readOnly, func(ctx context.Context, _ *mcp.CallToolRequest, in struct {
		mcpSessionInput
		Cursor string `json:"cursor,omitempty" jsonschema:"An item's seq or next_cursor; items after it are returned. Omit to start at the oldest retained item."`
	}) (*mcp.CallToolResult, struct {
		Items      []network.McpTranscriptItem `json:"items"`
		NextCursor string                      `json:"next_cursor,omitempty"`
		Truncated  bool                        `json:"truncated,omitempty" jsonschema:"Older items after the cursor are no longer retained."`
	}, error) {
		var out struct {
			Items      []network.McpTranscriptItem `json:"items"`
			NextCursor string                      `json:"next_cursor,omitempty"`
			Truncated  bool                        `json:"truncated,omitempty" jsonschema:"Older items after the cursor are no longer retained."`
		}
		since, err := strconv.ParseInt(network.CmpOr(in.Cursor, "0"), 10, 64)
		if err != nil || since < 0 {
			return nil, out, errors.New("invalid cursor")
		}
		entries, truncated, err := m.conversation(ctx, in.Node, in.SessionID, since)
		if err != nil {
			return nil, out, err
		}
		out.Items, out.NextCursor = network.Transcript(entries)
		out.Truncated = truncated
		return nil, out, nil
	})
	addTool(m, server, cat, "respond_permission", "Approve or deny a chat's permission request, by decision kind or option_id from get_attention or read_conversation. Repeating an applied answer succeeds without a change. Agents cannot use this.", idempotent, func(ctx context.Context, _ *mcp.CallToolRequest, in struct {
		mcpSessionInput
		RequestID string                      `json:"request_id" jsonschema:"Permission request ID."`
		Decision  sdkacp.PermissionOptionKind `json:"decision,omitempty" jsonschema:"The kind of option to choose."`
		OptionID  string                      `json:"option_id,omitempty" jsonschema:"An exact option ID; overrides decision."`
	}) (*mcp.CallToolResult, mcpAnswer, error) {
		if err := refuseAgent(ctx); err != nil {
			return nil, mcpAnswer{}, err
		}
		request, _, err := m.findRequest(ctx, in.Node, in.SessionID, "permission", "permission_result", in.RequestID)
		if err != nil {
			return nil, mcpAnswer{}, err
		}
		option := in.OptionID
		for _, choice := range request.Options {
			if option == "" && in.Decision != "" && choice.Decision == in.Decision {
				option = choice.ID
			}
		}
		if option == "" {
			return nil, mcpAnswer{}, errors.New("this request offers no option of that kind; pass option_id")
		}
		out, err := m.answerOnce(ctx, in.Node, in.SessionID, "permission", "permission_result", in.RequestID, option, func() error {
			_, err := callAPI[json.RawMessage](ctx, m, in.Node, "POST", "/api/sessions/"+url.PathEscape(in.SessionID)+"/conversation/permission", map[string]string{"request_id": in.RequestID, "option_id": option})
			return err
		})
		return nil, out, err
	})
	addTool(m, server, cat, "answer_question", "Answer a chat's question. Repeating an applied answer succeeds without a change. Agents cannot use this.", idempotent, func(ctx context.Context, _ *mcp.CallToolRequest, in struct {
		mcpSessionInput
		QuestionID string `json:"question_id" jsonschema:"Question ID from get_attention or read_conversation."`
		Answer     string `json:"answer" jsonschema:"The answer, or one of the question's options."`
	}) (*mcp.CallToolResult, mcpAnswer, error) {
		if err := refuseAgent(ctx); err != nil {
			return nil, mcpAnswer{}, err
		}
		out, err := m.answerOnce(ctx, in.Node, in.SessionID, "question", "answer", in.QuestionID, in.Answer, func() error {
			_, err := callAPI[json.RawMessage](ctx, m, in.Node, "POST", "/api/sessions/"+url.PathEscape(in.SessionID)+"/conversation/elicitation", map[string]string{"elicitation_id": in.QuestionID, "value": in.Answer})
			return err
		})
		return nil, out, err
	})
	addTool(m, server, cat, "cancel", "Cancel a task this chat sent (task_id: the other agent stops working on it and its answer is refused), or a chat's running turn (session_id), or only one of its subagents.", mutating, func(ctx context.Context, _ *mcp.CallToolRequest, in struct {
		TaskID    string `json:"task_id,omitempty" jsonschema:"A task this chat sent with send_message or run_helper."`
		SessionID string `json:"session_id,omitempty" jsonschema:"A chat whose running turn to cancel, from list_sessions."`
		Node      string `json:"node,omitempty" jsonschema:"Machine ID from list_nodes; omit for this machine."`
		Subagent  string `json:"subagent,omitempty" jsonschema:"With session_id: a subagent ID from read_conversation, to cancel only it."`
	}) (*mcp.CallToolResult, mcpCancelled, error) {
		if (in.TaskID == "") == (in.SessionID == "") {
			return nil, mcpCancelled{}, errors.New("pass task_id or session_id")
		}
		if in.TaskID != "" {
			state, err := m.cancelTask(ctx, in.TaskID)
			return nil, mcpCancelled{Cancelled: err == nil, State: state}, err
		}
		if err := m.agentMayChange(ctx, in.Node, in.SessionID); err != nil {
			return nil, mcpCancelled{}, err
		}
		var body any
		if in.Subagent != "" {
			body = map[string]string{"subagent": in.Subagent}
		}
		out, err := callAPI[mcpCancelled](ctx, m, in.Node, "POST", "/api/sessions/"+url.PathEscape(in.SessionID)+"/conversation/cancel", body)
		return nil, out, err
	})
	addTool(m, server, cat, "fork_session", "Fork a chat into a new chat that continues from its conversation so far, using the agent's own session fork. Give a helper fork a short task name.", mutating, func(ctx context.Context, _ *mcp.CallToolRequest, in struct {
		mcpSessionInput
		Name string `json:"name,omitempty" jsonschema:"Required for agents. Give the fork a short task name, up to 80 characters."`
	}) (*mcp.CallToolResult, mcpSession, error) {
		actor, _ := session.ActorFrom(ctx)
		if actor.Chat != "" && strings.TrimSpace(in.Name) == "" {
			return nil, mcpSession{}, errHelperName
		}
		parent := ""
		info, err := m.startHelper(ctx, &parent, func() (session.SessionInfo, error) {
			var body any
			if parent != "" || in.Name != "" {
				body = map[string]string{"parent_id": parent, "name": in.Name}
			}
			return callAPI[session.SessionInfo](ctx, m, in.Node, "POST", "/api/sessions/"+url.PathEscape(in.SessionID)+"/fork", body)
		})
		if err != nil {
			return nil, mcpSession{}, err
		}
		return nil, sessionView(info), nil
	})
	addTool(m, server, cat, "run_helper", "Delegate a task to a new helper chat with a short, specific task name shown to the person. Use this instead of a built-in subagent tool whose work this chat cannot show, such as Antigravity's invoke_subagent. The person can watch, open and stop the helper. It uses the gateway's chat permission defaults and runs in this chat's folder and mode. It returns at once; the helper's answer arrives in this chat as a reply that wakes it, so you may start several helpers and end your turn."+messageImageDescription, mutating, func(ctx context.Context, _ *mcp.CallToolRequest, in struct {
		network.ChatStartOptions
		messageImageInput
		Name   string   `json:"name" jsonschema:"Short task name, up to 80 characters. Example: Check OAuth redirects."`
		Prompt string   `json:"prompt,omitempty" jsonschema:"The whole task; the helper sees nothing else of this chat."`
		Agent  mcpAgent `json:"agent,omitempty" jsonschema:"Agent for the helper; defaults to this chat's agent."`
	}) (*mcp.CallToolResult, mcpHelperResult, error) {
		var out mcpHelperResult
		actor, _ := session.ActorFrom(ctx)
		if actor.Chat == "" {
			return nil, out, errors.New("run_helper is for a chat's agent; use start_session")
		}
		if strings.TrimSpace(in.Prompt) == "" && len(in.Images) == 0 {
			return nil, out, network.ErrEmptyPrompt
		}
		self, err := session.StoredSession(ctx, m.store.Reader, actor.Chat)
		if err != nil {
			return nil, out, err
		}
		images, err := m.messageImages(ctx, in.Images)
		if err != nil {
			return nil, out, err
		}
		if _, out.Session, err = m.startSession(ctx, nil, mcpStartInput{ChatStartOptions: in.ChatStartOptions, Directory: self.Directory, Agent: mcpAgent(network.CmpOr(string(in.Agent), self.Harness)), Mode: self.Mode, GitIdentity: self.GitIdentity, Name: in.Name}); err != nil {
			return nil, out, err
		}
		asked, err := m.ask(ctx, "", out.Session.ID, in.Prompt, "", false, images)
		out.TaskID = asked.TaskID
		return nil, out, err
	})
	addTool(m, server, cat, "get_usage", "Token, turn and cost usage for a time range, as the Usage page shows it: hourly rows, sessions and limit samples.", readOnly, func(ctx context.Context, _ *mcp.CallToolRequest, in struct {
		From string `json:"from,omitempty" jsonschema:"Range start, RFC 3339; omit for seven days before to."`
		To   string `json:"to,omitempty" jsonschema:"Range end, RFC 3339; omit for now."`
	}) (*mcp.CallToolResult, struct {
		Usage json.RawMessage `json:"usage"`
	}, error) {
		var out struct {
			Usage json.RawMessage `json:"usage"`
		}
		to, from := time.Now(), time.Time{}
		for _, field := range []struct {
			raw  string
			into *time.Time
		}{{in.To, &to}, {in.From, &from}} {
			if field.raw == "" {
				continue
			}
			parsed, err := time.Parse(time.RFC3339, field.raw)
			if err != nil {
				return nil, out, errors.New("from and to must be RFC 3339 times")
			}
			*field.into = parsed
		}
		if from.IsZero() {
			from = to.AddDate(0, 0, -7)
		}
		query := url.Values{"from": {strconv.FormatInt(from.Unix(), 10)}, "to": {strconv.FormatInt(to.Unix(), 10)}}
		response, err := m.do(ctx, "", "GET", "/api/usage?"+query.Encode(), nil)
		if err != nil {
			return nil, out, err
		}
		if response.body.Len() > mcpResultLimit/3 {
			return nil, out, errors.New("usage for this range is too large; narrow from and to")
		}
		out.Usage = bytes.Clone(response.body.Bytes())
		return nil, out, nil
	})
	addTool(m, server, cat, "get_limits", "Plan limits each agent reported, per machine, from the replicated limits table.", readOnly, func(ctx context.Context, _ *mcp.CallToolRequest, in mcpNodeInput) (*mcp.CallToolResult, mcpLimits, error) {
		out, err := callAPI[mcpLimits](ctx, m, in.Node, "GET", "/api/limits", nil)
		return nil, out, err
	})
}

type mcpLimits struct {
	Limits []harness.NodeLimit `json:"limits"`
}
