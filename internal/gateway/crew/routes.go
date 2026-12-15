package crew

import (
	"context"
	"encoding/json"
	"errors"
	"io"
	"net/http"
	"strconv"
	"strings"
	"time"

	runtimecrew "github.com/olegpustovit/agentpack/internal/crew"
	"github.com/olegpustovit/agentpack/internal/harness"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state"
)

type registrar interface{ Handle(string, http.Handler) }
type endpoint func(http.ResponseWriter, *http.Request, string) (any, error)

func Account(r *http.Request) string {
	actor, _ := session.ActorFrom(r.Context())
	return actor.Incarnation
}

func (s *Service) Register(mux registrar, wakes *WakeScheduler) {
	routes := map[string]endpoint{
		"GET /api/crew/agents":              s.listAgents,
		"POST /api/crew/agents":             s.saveAgent,
		"PATCH /api/crew/agents/{id}":       s.saveAgent,
		"DELETE /api/crew/agents/{id}":      s.deleteAgent,
		"GET /api/crew/threads":             s.listThreads,
		"POST /api/crew/threads":            s.saveThread,
		"GET /api/crew/threads/{id}":        s.getThread,
		"PATCH /api/crew/threads/{id}":      s.saveThread,
		"DELETE /api/crew/threads/{id}":     s.deleteThread,
		"GET /api/crew/threads/{id}/items":  s.listItems,
		"POST /api/crew/threads/{id}/items": s.postItem,
		"POST /api/crew/threads/{id}/stop":  s.stopThread,
		"POST /api/crew/threads/{id}/continue": func(_ http.ResponseWriter, r *http.Request, a string) (any, error) {
			return s.continueThread(r.Context(), a, r.PathValue("id"))
		},
		"GET /api/crew/threads/{id}/turns/{turn}/receipt": s.turnReceipt,
	}
	for pattern, fn := range routes {
		handler := s.serialize(handleEndpoint(fn))
		if !strings.HasPrefix(pattern, "GET ") && strings.Contains(pattern, "/threads/{id}") {
			handler = s.threadRoute(handler, false)
		}
		mux.Handle(pattern, s.accountRoute(handler))
	}
	mux.Handle("POST /api/crew/threads/{id}/items/{seq}/answer", s.accountRoute(s.threadRoute(handleEndpoint(s.answerItem), false)))
	// Attachments stream their own bounded body, so they skip accountRoute's small JSON read.
	blobs := s.ownerRoute(s.threadRoute(http.HandlerFunc(s.threadBlob), false))
	mux.Handle("POST /api/crew/threads/{id}/blobs", blobs)
	mux.Handle("GET /api/crew/threads/{id}/blobs/{sha}", blobs)
	mux.Handle("GET /api/crew/threads/{id}/progress", s.ownerRoute(s.threadRoute(handleEndpoint(s.threadProgress), false)))
	memory := s.accountRoute(s.serialize(s.memory.Handler(Account)))
	for _, pattern := range []string{"GET /api/crew/memories", "POST /api/crew/memories", "PATCH /api/crew/memories/{id}"} {
		mux.Handle(pattern, memory)
	}
	wakes.register(mux, func(pattern string, handler http.Handler) http.Handler {
		handler = s.serialize(handler)
		if pattern == "POST /api/crew/wakes/{id}/run" {
			handler = s.threadRoute(handler, true)
		}
		return s.accountRoute(handler)
	})
}

func handleEndpoint(fn endpoint) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		out, err := fn(w, r, Account(r))
		if err != nil {
			writeError(w, r, err)
			return
		}
		if out == nil {
			w.WriteHeader(http.StatusNoContent)
			return
		}
		network.WriteJSON(w, out)
	})
}

// Crew is owner-only: turns run on the machine-wide sign-in. 404 makes the UI hide Agents.
func (s *Service) ownerRoute(handler http.Handler) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		actor, _ := session.ActorFrom(r.Context())
		owner, err := s.store.CrewOwner(r.Context(), actor.Incarnation)
		if err == nil && !owner {
			err = state.ErrCrewNotFound
		}
		if err != nil {
			writeError(w, r, err)
			return
		}
		handler.ServeHTTP(w, r)
	})
}

func (s *Service) accountRoute(handler http.Handler) http.Handler {
	return s.ownerRoute(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Method == http.MethodGet || r.Method == http.MethodHead {
			handler.ServeHTTP(w, r)
			return
		}
		// Read a bounded body before dispatch, including for slow clients.
		controller := http.NewResponseController(w)
		_ = controller.SetReadDeadline(time.Now().Add(10 * time.Second))
		defer controller.SetReadDeadline(time.Time{})
		raw, err := io.ReadAll(http.MaxBytesReader(w, r.Body, 128<<10))
		if err != nil {
			writeError(w, r, state.ErrCrewInvalid)
			return
		}
		r.Body = io.NopCloser(strings.NewReader(string(raw)))
		handler.ServeHTTP(w, r)
		s.signal()
	}))
}

// threadBlob stores and serves a thread's attachments with the chat blob store's limits.
func (s *Service) threadBlob(w http.ResponseWriter, r *http.Request) {
	dir := runtimecrew.ThreadBlobDir(s.Home, r.PathValue("id"))
	if r.Method == http.MethodGet {
		network.ServeSessionBlob(w, r, dir, r.PathValue("sha"))
		return
	}
	network.UploadSessionBlob(w, r, dir, nil)
}

// threadRoute resolves the owner before locking local dispatch or forwarding.
func (s *Service) threadRoute(handler http.Handler, wakeRun bool) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		ctx, account, threadID := r.Context(), Account(r), r.PathValue("id")
		if wakeRun {
			wake, err := s.store.CrewWake(ctx, account, threadID)
			if err != nil {
				writeWakeError(w, r, err)
				return
			}
			threadID = wake.ThreadID
		}
		thread, err := s.store.CrewThread(ctx, account, threadID)
		if err != nil {
			writeError(w, r, err)
			return
		}
		local, err := s.store.NodeID(ctx)
		if err != nil {
			writeError(w, r, err)
			return
		}
		if thread.NodeID == local || thread.NodeID == "" {
			handler.ServeHTTP(w, r)
			return
		}
		actor, _ := session.ActorFrom(ctx)
		if actor.Kind == "peer" {
			writeError(w, r, state.ErrCrewThreadOffline)
			return
		}
		s.host.ForwardCrew(w, r, thread.NodeID)
	})
}

func (s *Service) threadProgress(w http.ResponseWriter, r *http.Request, account string) (any, error) {
	w.Header().Set("Cache-Control", "no-store")
	s.mu.Lock()
	defer s.mu.Unlock()
	active, ok := s.active[r.PathValue("id")]
	if !ok || active.binding.AccountID != account || active.ctx.Err() != nil || active.progress == "" {
		return nil, nil
	}
	return struct {
		TurnID string `json:"turn_id"`
		Text   string `json:"text"`
	}{active.binding.TurnID, active.progress}, nil
}

func (s *Service) serialize(handler http.Handler) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Method != http.MethodGet && r.Method != http.MethodHead {
			s.mu.Lock()
			defer s.mu.Unlock()
		}
		if r.Context().Err() == nil {
			handler.ServeHTTP(w, r)
		}
	})
}

func writeError(w http.ResponseWriter, r *http.Request, err error) {
	status, code := http.StatusInternalServerError, "crew_failed"
	switch {
	case errors.Is(err, state.ErrCrewNotFound):
		status, code = http.StatusNotFound, "not_found"
	case errors.Is(err, state.ErrCrewThreadOffline):
		status, code = http.StatusServiceUnavailable, "thread_offline"
	case errors.Is(err, state.ErrCrewBuildLimit):
		status, code = http.StatusConflict, "build_limit"
	case errors.Is(err, state.ErrCrewConflict), errors.Is(err, state.ErrCrewBusy):
		status, code = http.StatusConflict, "conflict"
	case errors.Is(err, state.ErrCrewInvalid):
		status, code = http.StatusBadRequest, "invalid_request"
	case errors.Is(err, state.ErrCrewBuildsOff):
		status, code = http.StatusUnprocessableEntity, "builds_off"
	case errors.Is(err, state.ErrCrewBuildScope):
		status, code = http.StatusUnprocessableEntity, "build_scope"
	case errors.Is(err, state.ErrCrewNoCheckout):
		status, code = http.StatusUnprocessableEntity, "checkout_unavailable"
	}
	if event := obs.From(r.Context()); event != nil {
		event.Fail(errors.New(code))
	}
	w.Header().Set("Content-Type", "application/json")
	w.WriteHeader(status)
	network.WriteJSON(w, map[string]string{"error": code})
}

func decode(r *http.Request, out any) error {
	d := json.NewDecoder(r.Body)
	if err := d.Decode(out); err != nil || d.Decode(new(json.RawMessage)) != io.EOF {
		return state.ErrCrewInvalid
	}
	return nil
}

func timestamp(ms int64) string {
	if ms == 0 {
		return ""
	}
	return time.UnixMilli(ms).UTC().Format(time.RFC3339Nano)
}

type agentWorkspace struct {
	Node string `json:"node"`
	Path string `json:"path"`
}

type agentResponse struct {
	state.CrewAgent
	Seed      int64           `json:"seed"`
	CreatedAt string          `json:"created_at,omitempty"`
	RetiredAt string          `json:"retired_at,omitempty"`
	Workspace *agentWorkspace `json:"workspace,omitempty"`
}

func (s *Service) showAgent(ctx context.Context, a state.CrewAgent) (agentResponse, error) {
	seed, _ := strconv.ParseInt(a.Seed, 10, 64)
	out := agentResponse{CrewAgent: a, Seed: seed, CreatedAt: timestamp(a.CreatedAt), RetiredAt: timestamp(a.RetiredAt)}
	if s.Home == "" {
		return out, nil
	}
	node, err := s.store.NodeID(ctx)
	if err != nil {
		return out, err
	}
	path, err := EnsureWorkspace(s.Home, a.ID)
	if err != nil {
		return out, err
	}
	out.Workspace = &agentWorkspace{Node: node, Path: path}
	return out, nil
}

func (s *Service) listAgents(_ http.ResponseWriter, r *http.Request, account string) (any, error) {
	agents, err := s.store.CrewAgents(r.Context(), account)
	if err != nil {
		return nil, err
	}
	out := make([]agentResponse, 0, len(agents))
	for _, a := range agents {
		agent, err := s.showAgent(r.Context(), a)
		if err != nil {
			return nil, err
		}
		out = append(out, agent)
	}
	return map[string]any{"agents": out}, nil
}

func (s *Service) saveAgent(_ http.ResponseWriter, r *http.Request, account string) (any, error) {
	var agent state.CrewAgent
	id := r.PathValue("id")
	if id != "" {
		var err error
		agent, err = s.store.CrewAgent(r.Context(), account, id)
		if err != nil {
			return nil, err
		}
		agent.Rev = 0
	} else {
		agent.BuildsMax = 1
	}
	input := struct {
		*state.CrewAgent
		Seed       json.RawMessage `json:"seed"`
		Connectors *[]string       `json:"connectors"`
	}{CrewAgent: &agent}
	if err := decode(r, &input); err != nil {
		return nil, err
	}
	if input.Connectors != nil {
		actor, _ := session.ActorFrom(r.Context())
		if actor.Kind != "browser" && actor.Kind != "local" && actor.Kind != "peer" {
			return nil, state.ErrCrewNotFound
		}
		agent.Connectors = *input.Connectors
	}
	if id != "" && agent.Rev <= 0 {
		return nil, state.ErrCrewInvalid
	}
	if id == "" && agent.ID != "" {
		return nil, state.ErrCrewInvalid
	}
	if id == "" && strings.TrimSpace(agent.Job) == "" {
		return nil, state.ErrCrewInvalid
	}
	agent.ID = id
	if len(input.Seed) > 0 {
		var seed int64
		if err := json.Unmarshal(input.Seed, &seed); err == nil {
			agent.Seed = strconv.FormatInt(seed, 10)
		} else if err := json.Unmarshal(input.Seed, &agent.Seed); err != nil {
			return nil, state.ErrCrewInvalid
		} else if _, err = strconv.ParseInt(agent.Seed, 10, 64); err != nil {
			return nil, state.ErrCrewInvalid
		}
	}
	if id == "" {
		if err := s.nameNewAgent(r.Context(), account, &agent); err != nil {
			return nil, err
		}
	}
	if err := validateCharter(agent); err != nil {
		return nil, err
	}
	saved, err := s.store.SaveCrewAgent(r.Context(), account, agent)
	if err != nil {
		return nil, err
	}
	return s.showAgent(r.Context(), saved)
}

func (s *Service) deleteAgent(_ http.ResponseWriter, r *http.Request, account string) (any, error) {
	a, err := s.store.CrewAgent(r.Context(), account, r.PathValue("id"))
	if err != nil {
		return nil, err
	}
	return nil, s.store.RetireCrewAgent(r.Context(), account, a.ID, a.Rev)
}

type itemResponse struct {
	state.CrewItem
	At string `json:"at"`
}

func showItem(item state.CrewItem) itemResponse { return itemResponse{item, timestamp(item.At)} }

type turnResponse struct {
	SessionID  string `json:"session_id,omitempty"`
	ID         string `json:"id"`
	AgentID    string `json:"agent_id"`
	TriggerSeq int64  `json:"trigger_seq"`
	Status     string `json:"status"`
	StartedAt  string `json:"started_at,omitempty"`
	EndedAt    string `json:"ended_at,omitempty"`
}

func showTurn(t state.CrewTurn) turnResponse {
	return turnResponse{t.SessionID, t.ID, t.AgentID, t.TriggerSeq, t.Status, timestamp(t.StartedAt), timestamp(t.EndedAt)}
}

type buildRef struct {
	SessionID string `json:"session_id"`
	AgentID   string `json:"agent_id,omitempty"`
	State     string `json:"state"`
}

type threadResponse struct {
	state.CrewThread
	Harness       string             `json:"harness"`
	Model         string             `json:"model"`
	CreatedAt     string             `json:"created_at"`
	ArchivedAt    string             `json:"archived_at,omitempty"`
	Members       []state.CrewMember `json:"members"`
	Last          *itemResponse      `json:"last_item,omitempty"`
	Asks          int                `json:"asks"`
	AskingAgent   string             `json:"asking_agent,omitempty"`
	Working       bool               `json:"working"`
	WorkingAgent  string             `json:"working_agent,omitempty"`
	LastTurn      string             `json:"last_turn,omitempty"`
	Builds        []buildRef         `json:"builds"`
	WorkingBuilds int                `json:"working_builds"`
}

func (s *Service) threadView(r *http.Request, a string, t state.CrewThread) (threadResponse, error) {
	v := threadResponse{CrewThread: t, Harness: t.Harness, Model: t.Model, CreatedAt: timestamp(t.CreatedAt), ArchivedAt: timestamp(t.ArchivedAt), Builds: []buildRef{}}
	ctx := r.Context()
	var err error
	v.Members, err = s.store.CrewMembers(ctx, a, t.ID)
	if err != nil {
		return v, err
	}
	posts, err := s.store.CrewTail(ctx, a, t.ID, 0, 1<<63-1, 1)
	if err != nil {
		return v, err
	}
	if len(posts) > 0 {
		last := showItem(posts[0])
		v.Last = &last
	}
	asks, err := s.store.CrewOpenQuestions(ctx, a, t.ID)
	if err != nil {
		return v, err
	}
	pending, err := s.store.CrewPendingBuildRequests(ctx, a, t.ID)
	if err != nil {
		return v, err
	}
	v.Asks = len(asks) + pending
	if len(asks) > 0 {
		v.AskingAgent = asks[0].AuthorID
	}
	for _, status := range []string{"running", "queued"} {
		turns, err := s.store.CrewTurns(ctx, a, t.ID, status)
		if err != nil {
			return v, err
		}
		if len(turns) > 0 {
			v.Working, v.WorkingAgent = true, turns[0].AgentID
			break
		}
	}
	if !v.Working {
		// The sidebar shows a latest turn that failed or was stopped.
		last, err := s.store.CrewLastTurn(ctx, a, t.ID)
		if err != nil && !errors.Is(err, state.ErrCrewNotFound) {
			return v, err
		}
		switch last.Status {
		case "failed", "interrupted":
			v.LastTurn = last.Status
		}
	}
	builds, err := s.store.CrewBuildItems(ctx, a, t.ID, 0, 1<<63-1, 200)
	if err != nil {
		return v, err
	}
	for _, item := range builds {
		var b buildRef
		if err := json.Unmarshal(item.Body, &b); err != nil || b.SessionID == "" {
			continue
		}
		if b.AgentID == "" && item.AuthorKind == "agent" {
			b.AgentID = item.AuthorID
		}
		switch b.State {
		case "queued", "starting", "running", "working", "needs_you":
			v.WorkingBuilds++
		}
		v.Builds = append(v.Builds, b)
	}
	return v, nil
}

func (s *Service) listThreads(_ http.ResponseWriter, r *http.Request, account string) (any, error) {
	rows, err := s.store.CrewThreads(r.Context(), account)
	if err != nil {
		return nil, err
	}
	threads := make([]threadResponse, 0, len(rows))
	for _, row := range rows {
		t, err := s.threadView(r, account, row)
		if err != nil {
			return nil, err
		}
		threads = append(threads, t)
	}
	return map[string]any{"threads": threads}, nil
}

func (s *Service) getThread(_ http.ResponseWriter, r *http.Request, account string) (any, error) {
	t, err := s.store.CrewThread(r.Context(), account, r.PathValue("id"))
	if err != nil {
		return nil, err
	}
	return s.threadView(r, account, t)
}

func (s *Service) saveThread(_ http.ResponseWriter, r *http.Request, account string) (any, error) {
	id := r.PathValue("id")
	var t state.CrewThread
	if id != "" {
		var err error
		t, err = s.store.CrewThread(r.Context(), account, id)
		if err != nil {
			return nil, err
		}
		t.Rev = 0
	}
	in := struct {
		Title      *string  `json:"title"`
		Lead       *string  `json:"lead"`
		ProjectKey *string  `json:"project_key"`
		Harness    *string  `json:"harness"`
		Model      *string  `json:"model"`
		Agents     []string `json:"agents"`
		Rev        int64    `json:"rev"`
	}{}
	if err := decode(r, &in); err != nil {
		return nil, err
	}
	if id != "" && in.Rev <= 0 {
		return nil, state.ErrCrewInvalid
	}
	t.Rev = in.Rev
	if in.Title != nil {
		t.Title = *in.Title
	}
	if in.Lead != nil {
		t.Lead = *in.Lead
	}
	if in.ProjectKey != nil {
		t.ProjectKey = *in.ProjectKey
	}
	if in.Harness != nil {
		if *in.Harness != "" {
			if _, err := harness.ParseTarget(*in.Harness); err != nil {
				return nil, state.ErrCrewInvalid
			}
		}
		t.Harness = *in.Harness
	}
	if in.Model != nil {
		t.Model = *in.Model
	}
	if len(t.Title) > 512 || len(t.ProjectKey) > 1024 || len(in.Agents) > 64 {
		return nil, state.ErrCrewInvalid
	}
	saved, err := s.store.SaveCrewThread(r.Context(), account, t, in.Agents)
	if err != nil {
		return nil, err
	}
	return s.threadView(r, account, saved)
}

func (s *Service) deleteThread(_ http.ResponseWriter, r *http.Request, account string) (any, error) {
	id := r.PathValue("id")
	if err := s.store.ArchiveCrewThread(r.Context(), account, id, time.Now()); err != nil {
		return nil, err
	}
	s.cancelThread(id)
	return nil, nil
}

func (s *Service) listItems(_ http.ResponseWriter, r *http.Request, account string) (any, error) {
	q := r.URL.Query()
	after := int64(-1)
	var err error
	if q.Get("after") != "" {
		after, err = strconv.ParseInt(q.Get("after"), 10, 64)
		if err != nil || after < 0 {
			return nil, state.ErrCrewInvalid
		}
	}
	limit := 200
	if q.Get("limit") != "" {
		limit, err = strconv.Atoi(q.Get("limit"))
		if err != nil || limit <= 0 {
			return nil, state.ErrCrewInvalid
		}
	}
	id := r.PathValue("id")
	rows, high, err := s.store.CrewItems(r.Context(), account, id, after, limit)
	if err != nil {
		return nil, err
	}
	items := make([]itemResponse, 0, len(rows))
	for _, row := range rows {
		items = append(items, showItem(row))
	}
	rowsTurn, err := s.store.CrewTurns(r.Context(), account, id, "")
	if err != nil {
		return nil, err
	}
	turns := make([]turnResponse, 0, len(rowsTurn))
	for _, row := range rowsTurn {
		turns = append(turns, showTurn(row))
	}
	return map[string]any{"items": items, "high_water": high, "turns": turns}, nil
}

func (s *Service) postItem(_ http.ResponseWriter, r *http.Request, account string) (any, error) {
	var in postInput
	if err := decode(r, &in); err != nil {
		return nil, err
	}
	return s.post(r.Context(), account, r.PathValue("id"), in)
}

func (s *Service) stopThread(_ http.ResponseWriter, r *http.Request, account string) (any, error) {
	id := r.PathValue("id")
	if err := s.store.StopCrewThread(r.Context(), account, id, time.Now()); err != nil {
		return nil, err
	}
	s.cancelThread(id)
	return nil, nil
}

func (s *Service) answerItem(_ http.ResponseWriter, r *http.Request, account string) (any, error) {
	var in struct {
		OpID  string `json:"op_id"`
		Value string `json:"value"`
	}
	if err := decode(r, &in); err != nil {
		return nil, err
	}
	if !validOwnerOp(in.OpID) || strings.TrimSpace(in.Value) == "" || len(in.Value) > 4096 {
		return nil, state.ErrCrewInvalid
	}
	seq, err := strconv.ParseInt(r.PathValue("seq"), 10, 64)
	if err != nil || seq <= 0 {
		return nil, state.ErrCrewInvalid
	}
	thread := r.PathValue("id")
	ctx := r.Context()
	prior, err := s.store.CrewItem(ctx, account, thread, seq)
	if err != nil {
		return nil, err
	}
	if prior.Kind == "build_request" || prior.Kind == "build" {
		item, err := s.builds.Answer(ctx, account, thread, seq, in.OpID, in.Value)
		return routed(item, state.CrewTurn{}), err
	}
	if prior.Kind != "question" {
		return nil, state.ErrCrewNotFound
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	item, turn, err := s.store.AnswerCrewQuestion(ctx, account, state.CrewItem{ThreadID: thread, AuthorKind: "owner", Kind: "answer", Body: jsonBody(map[string]string{"value": in.Value}), ReplyTo: seq, OpID: in.OpID})
	return routed(item, turn), err
}
