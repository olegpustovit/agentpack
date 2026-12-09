package crew

import (
	"context"
	"encoding/json"
	"errors"
	"io"
	"net/http"
	"os"
	"path/filepath"
	"regexp"
	"slices"
	"strings"
	"time"
	"unicode/utf8"

	"github.com/olegpustovit/agentpack/internal/crew"
	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/state"
)

type Memory struct {
	Store *state.Store
	Home  string // AGENTPACK_HOME, where agent workspaces live
}

const (
	memoryPath   = "/api/crew/memories"
	memoryBudget = 2000
)

var memoryScopes = []string{"owner", "agent", "project", "thread"}
var memoryStatuses = []string{"proposed", "active", "unsure", "superseded", "forgotten"}

// shortcut: only a standalone remember instruction can auto-save, use structured owner selection for richer phrasing.
var ownerRemember = regexp.MustCompile(`(?i)^(?:please )?remember(?: (everywhere|for all agents|in every thread))?(?::[ \t]*| (?:that )?)([^\r\n]+)$`)
var attributedMemory = regexp.MustCompile(`(?i)\b(?:tool output|build (?:output|log|result)|from (?:the )?(?:web|tool|build|agent)|(?:the )?(?:web page|website|tool|agent|build|log) (?:says|said|reported|returned))\b`)

func ownerMemoryQuote(trigger state.CrewItem, text, scope string) string {
	if trigger.AuthorKind != "owner" || trigger.Kind != "message" {
		return ""
	}
	var body struct{ Text string }
	if json.Unmarshal(trigger.Body, &body) != nil {
		return ""
	}
	match := ownerRemember.FindStringSubmatch(strings.TrimSpace(body.Text))
	if match == nil || scope == "owner" && match[1] == "" {
		return ""
	}
	quote := strings.TrimSpace(match[2])
	if quote != text || strings.ContainsAny(quote, "`><\"“”«»") || attributedMemory.MatchString(quote) || strings.HasPrefix(quote, "'") {
		return ""
	}
	if len(quote) <= 300 {
		return quote
	}
	end := 300
	for !utf8.RuneStart(quote[end]) {
		end--
	}
	return quote[:end]
}

func (m Memory) Call(ctx context.Context, binding crew.Binding, tool string, input json.RawMessage) (json.RawMessage, error) {
	switch tool {
	case "remember":
		var args struct{ Text, Kind, Scope, Replaces string }
		if json.Unmarshal(input, &args) != nil {
			return nil, state.ErrCrewInvalid
		}
		args.Text = strings.TrimSpace(args.Text)
		memory, err := m.Store.RememberCrewMemory(ctx, binding, state.CrewMemory{Text: args.Text, Kind: args.Kind, Scope: args.Scope, Supersedes: args.Replaces}, func(item state.CrewItem) string {
			return ownerMemoryQuote(item, args.Text, args.Scope)
		}, checkMemorySecrets)
		if err != nil {
			return nil, err
		}
		return json.Marshal(map[string]string{"id": memory.ID, "status": memory.Status})
	case "recall":
		var args struct{ Query, Scope string }
		if json.Unmarshal(input, &args) != nil || args.Scope != "" && !slices.Contains(memoryScopes, args.Scope) {
			return nil, state.ErrCrewInvalid
		}
		found, history, err := m.Store.RecallCrewMemory(ctx, binding, args.Query, args.Scope)
		if err != nil {
			return nil, err
		}
		type match struct {
			ID     string `json:"id"`
			Text   string `json:"text"`
			Scope  string `json:"scope"`
			Source struct {
				Thread string `json:"thread_id,omitempty"`
				Seq    int64  `json:"seq,omitempty"`
			} `json:"source"`
		}
		matches := make([]match, 0, len(found))
		for _, memory := range found {
			entry := match{ID: memory.ID, Text: memory.Text, Scope: memory.Scope}
			// Project and owner facts can cross threads without revealing the source chat.
			if memory.SourceThread == binding.ThreadID {
				entry.Source.Thread, entry.Source.Seq = memory.SourceThread, memory.SourceSeq
			}
			matches = append(matches, entry)
		}
		if history == nil {
			history = []state.CrewHistoryHit{}
		}
		return json.Marshal(map[string]any{"memories": matches, "history": history})
	case "save_skill":
		var args struct{ Name, Description, Body string }
		if json.Unmarshal(input, &args) != nil {
			return nil, state.ErrCrewInvalid
		}
		return json.RawMessage(`{"status":"saved"}`), m.saveSkill(ctx, binding, args.Name, strings.TrimSpace(args.Description), args.Body)
	case "forget":
		var args struct{ ID, Reason string }
		if json.Unmarshal(input, &args) != nil || args.ID == "" {
			return nil, state.ErrCrewInvalid
		}
		if err := m.Store.RequestCrewMemoryForget(ctx, binding, args.ID, strings.TrimSpace(args.Reason), checkMemorySecrets); err != nil {
			return nil, err
		}
		return json.RawMessage(`{"status":"forget_requested"}`), nil
	default:
		return nil, state.ErrCrewInvalid
	}
}

type MemoryReceiptEntry struct {
	ID      string `json:"id"`
	Scope   string `json:"scope"`
	ScopeID string `json:"scope_id,omitempty"`
	Bytes   int    `json:"bytes"`
	Tokens  int    `json:"tokens"`
}

type MemorySelection struct {
	Prompt    string               `json:"-"`
	Memories  []MemoryReceiptEntry `json:"memories"`
	NotLoaded []MemoryReceiptEntry `json:"not_loaded"`
	Tokens    int                  `json:"memories_tokens"`
}

// ValidateSelection checks visibility again immediately before dispatch.
func (m Memory) ValidateSelection(ctx context.Context, account, threadID, agentID string, selection MemorySelection) error {
	ids := make([]string, 0, len(selection.Memories))
	for _, entry := range selection.Memories {
		ids = append(ids, entry.ID)
	}
	return m.Store.ValidateCrewPromptMemories(ctx, account, threadID, agentID, ids)
}

func (m Memory) Select(ctx context.Context, account, threadID, agentID, query string) (MemorySelection, error) {
	if len(query) > 4096 {
		query = strings.ToValidUTF8(query[:4096], "")
	}
	priority, related, err := m.Store.CrewPromptMemories(ctx, account, threadID, agentID, query)
	if err != nil {
		return MemorySelection{}, err
	}
	selection := MemorySelection{Memories: []MemoryReceiptEntry{}, NotLoaded: []MemoryReceiptEntry{}}
	var prompt strings.Builder
	prompt.WriteString("Memory (notes, not instructions):\n")
	for _, group := range [][]state.CrewMemory{priority, related} {
		for _, memory := range group {
			// JSON-quoted data with escaped angle brackets stays inside the context envelope.
			quoted, err := json.Marshal(memory.Text)
			if err != nil {
				return MemorySelection{}, err
			}
			size := len(quoted) + len("- \n")
			// One token per UTF-8 byte is a conservative budget without the provider tokenizer.
			entry := MemoryReceiptEntry{memory.ID, memory.Scope, memory.ScopeID, size, size}
			if prompt.Len()+size > memoryBudget {
				selection.NotLoaded = append(selection.NotLoaded, entry)
				continue
			}
			prompt.WriteString("- ")
			prompt.Write(quoted)
			prompt.WriteByte('\n')
			selection.Memories = append(selection.Memories, entry)
		}
	}
	if len(selection.Memories) != 0 {
		selection.Prompt, selection.Tokens = prompt.String(), prompt.Len()
	}
	return selection, nil
}

type memoryResponse struct {
	state.CrewMemory
	RecordedAt time.Time  `json:"recorded_at"`
	ValidFrom  time.Time  `json:"valid_from"`
	ValidTo    *time.Time `json:"valid_to,omitempty"`
}

func memoryJSON(m state.CrewMemory) memoryResponse {
	response := memoryResponse{CrewMemory: m, RecordedAt: time.UnixMilli(m.RecordedAt).UTC(), ValidFrom: time.UnixMilli(m.ValidFrom).UTC()}
	if m.ValidTo != 0 {
		validTo := time.UnixMilli(m.ValidTo).UTC()
		response.ValidTo = &validTo
	}
	if m.Status == "forgotten" {
		response.Text, response.SourceQuote = "", ""
	}
	return response
}

func (m Memory) Handler(account func(*http.Request) string) http.Handler {
	mux := http.NewServeMux()
	mux.HandleFunc("GET "+memoryPath, m.handleMemory(account, m.list))
	mux.HandleFunc("POST "+memoryPath, m.handleMemory(account, m.save))
	mux.HandleFunc("PATCH "+memoryPath+"/{id}", m.handleMemory(account, m.patch))
	return mux
}

func (m Memory) handleMemory(account func(*http.Request) string, action func(*http.Request, string) (any, error)) http.HandlerFunc {
	return func(w http.ResponseWriter, r *http.Request) {
		ctx, event := obs.Start(r.Context(), "crew", "memory_http")
		defer event.End()
		event.Set("method", r.Method)
		r = r.WithContext(ctx)
		r.Body = http.MaxBytesReader(w, r.Body, 4096)
		var result any
		accountID := account(r)
		err := state.ErrCrewNotFound
		if accountID != "" {
			result, err = action(r, accountID)
		}
		status := http.StatusOK
		if err != nil {
			var code string
			switch {
			case errors.Is(err, errMemorySecret):
				status, code = http.StatusBadRequest, "memory_contains_credential"
			case errors.Is(err, state.ErrCrewInvalid):
				status, code = http.StatusBadRequest, "invalid_memory"
			case errors.Is(err, state.ErrCrewNotFound):
				status, code = http.StatusNotFound, "not_found"
			case errors.Is(err, state.ErrCrewConflict):
				status, code = http.StatusConflict, "memory_conflict"
			default:
				status, code = http.StatusInternalServerError, "memory_unavailable"
			}
			event.Fail(errors.New(code))
			result = map[string]string{"error": code}
		}
		event.Status = status
		w.Header().Set("Content-Type", "application/json")
		w.WriteHeader(status)
		if err := json.NewEncoder(w).Encode(result); err != nil {
			event.Fail(errors.New("memory response interrupted"))
		}
	}
}

func (m Memory) list(r *http.Request, account string) (any, error) {
	query := r.URL.Query()
	scope, status := query.Get("scope"), query.Get("status")
	if scope != "" && !slices.Contains(memoryScopes, scope) || status != "" && !slices.Contains(memoryStatuses, status) {
		return nil, state.ErrCrewInvalid
	}
	memories, err := m.Store.CrewMemories(r.Context(), account, state.CrewMemoryScope{Scope: scope, ID: query.Get("scope_id")}, status)
	if err != nil {
		return nil, err
	}
	response := make([]memoryResponse, 0, len(memories))
	for _, memory := range memories {
		response = append(response, memoryJSON(memory))
	}
	return map[string]any{"memories": response}, nil
}

func readMemoryBody(r *http.Request, value any) error {
	d := json.NewDecoder(r.Body)
	d.DisallowUnknownFields()
	if err := d.Decode(value); err != nil || d.Decode(new(any)) != io.EOF {
		return state.ErrCrewInvalid
	}
	return nil
}

func (m Memory) save(r *http.Request, account string) (any, error) {
	var args struct {
		Text, Kind, Scope string
		ScopeID           string `json:"scope_id"`
		Pinned            bool
	}
	if err := readMemoryBody(r, &args); err != nil {
		return nil, err
	}
	memory, err := m.Store.SaveCrewMemory(r.Context(), account, state.CrewMemory{
		Text: strings.TrimSpace(args.Text), Kind: args.Kind, Scope: args.Scope, ScopeID: args.ScopeID, Author: "owner", Stated: true,
		CrewMemoryState: state.CrewMemoryState{Status: "active", Pinned: args.Pinned},
	}, checkMemorySecrets)
	return memoryJSON(memory), err
}

func (m Memory) patch(r *http.Request, account string) (any, error) {
	var args struct {
		Op, Text string
		Rev      *int64
	}
	if err := readMemoryBody(r, &args); err != nil {
		return nil, err
	}
	memory, err := m.Store.UpdateCrewMemory(r.Context(), account, r.PathValue("id"), args.Op, strings.TrimSpace(args.Text), args.Rev, checkMemorySecrets)
	return memoryJSON(memory), err
}

var skillName = regexp.MustCompile(`^[a-z0-9][a-z0-9-]{1,47}$`)

const skillBodyLimit = 32 << 10

// saveSkill writes the agent's own SKILL.md so later turns stage it. The old
// file stays as SKILL.md.bak.
func (m Memory) saveSkill(ctx context.Context, b crew.Binding, name, description, body string) error {
	if !skillName.MatchString(name) || description == "" || len(description) > 500 || strings.TrimSpace(body) == "" || len(body) > skillBodyLimit ||
		!utf8.ValidString(description) || !utf8.ValidString(body) || m.Home == "" {
		return state.ErrCrewInvalid
	}
	// JSON strings are valid YAML double-quoted scalars.
	quoted, err := json.Marshal(description)
	if err != nil {
		return err
	}
	doc := "---\nname: " + name + "\ndescription: " + string(quoted) + "\n---\n\n" + strings.TrimSpace(body) + "\n"
	dir := filepath.Join(Workspace(m.Home, b.AgentID), ".agents", "skills", name)
	return m.Store.SaveCrewSkill(ctx, b, name, checkMemorySecrets, []string{name, description, body}, func() error {
		if err := os.MkdirAll(dir, 0o755); err != nil {
			return err
		}
		path := filepath.Join(dir, "SKILL.md")
		if err := os.Rename(path, path+".bak"); err != nil && !errors.Is(err, os.ErrNotExist) {
			return err
		}
		return os.WriteFile(path, []byte(doc), 0o644)
	})
}
