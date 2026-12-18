package integration

import (
	"encoding/json"
	"fmt"
	"net/http"
	"net/url"
	"path/filepath"
	"regexp"
	"strings"
	"sync"
	"testing"

	"github.com/olegpustovit/agentpack/internal/sqlite"
	"github.com/olegpustovit/agentpack/internal/state"
)

type mcpReplayResponse struct {
	Status  int               `json:"status"`
	Headers map[string]string `json:"headers,omitempty"`
	Body    string            `json:"body"`
}

type mcpReplayStep struct {
	Kind    string            `json:"kind,omitempty"`
	Method  string            `json:"method,omitempty"`
	Path    string            `json:"path,omitempty"`
	Request map[string]string `json:"request,omitempty"`
	Input   string            `json:"input,omitempty"`
	Reply   mcpReplayResponse `json:"reply"`
	Binds   map[string]string `json:"binds,omitempty"`
}

type mcpReplayRecorder struct {
	mu     sync.Mutex
	phase  string
	phases map[string][]mcpReplayStep
	names  []string
	origin string
}

var mcpConsent = regexp.MustCompile(`name="consent" value="([0-9a-f]+)"`)

var mcpResponseHeaders = []string{"Content-Type", "Cache-Control", "Location", "Allow", "Www-Authenticate", "Access-Control-Allow-Origin", "Access-Control-Allow-Methods", "Access-Control-Allow-Headers", "Content-Security-Policy", "Referrer-Policy", "Retry-After"}

func newMCPReplayRecorder(t *testing.T, origin string) *mcpReplayRecorder {
	t.Helper()
	if goParityFixtureDir(t) == "" {
		return nil
	}
	r := &mcpReplayRecorder{phase: "oauth", phases: map[string][]mcpReplayStep{}, origin: origin}
	t.Cleanup(func() {
		for phase, steps := range r.phases {
			recordGoParity(t, phase+".json", steps)
		}
	})
	return r
}

func (r *mcpReplayRecorder) setPhase(phase string) {
	if r != nil {
		r.phase = phase
	}
}

func (r *mcpReplayRecorder) symbol(raw, symbol string) {
	if r != nil {
		r.names = append(r.names, raw, symbol)
	}
}

func (r *mcpReplayRecorder) observe(kind, method, path string, header map[string]string, input string, response *http.Response, data []byte) {
	if r == nil {
		return
	}
	r.mu.Lock()
	defer r.mu.Unlock()
	rawURL := r.origin
	escaped := url.QueryEscape(rawURL)
	inputNames := append([]string{escaped, "$ENCODED_ORIGIN", rawURL, "$ORIGIN", "BASE", "$ORIGIN"}, r.names...)
	replace := strings.NewReplacer(inputNames...)
	step := mcpReplayStep{Kind: kind, Method: method, Path: replace.Replace(path), Input: replace.Replace(input), Request: make(map[string]string), Reply: mcpReplayResponse{Status: response.StatusCode, Headers: map[string]string{}}}
	for key, value := range header {
		step.Request[key] = replace.Replace(value)
	}
	bind := func(source, raw string) {
		if raw == "" {
			return
		}
		for i := 0; i < len(r.names); i += 2 {
			if r.names[i] == raw {
				return
			}
		}
		if step.Binds == nil {
			step.Binds = map[string]string{}
		}
		key := fmt.Sprintf("$ID_%03d", len(r.names)/2+1)
		r.symbol(raw, key)
		step.Binds[source] = key
	}
	var object map[string]any
	if json.Unmarshal(data, &object) == nil {
		if path == "/oauth/register" || path == "/oauth/token" {
			for _, field := range []string{"client_id", "access_token", "refresh_token"} {
				value, _ := object[field].(string)
				bind(field, value)
			}
		}
		if path == "/mcp" && strings.Contains(input, `"name":"send_message"`) {
			result, _ := object["result"].(map[string]any)
			structured, _ := result["structuredContent"].(map[string]any)
			task, _ := structured["task_id"].(string)
			bind("task", task)
		}
	}
	if strings.HasPrefix(path, "/oauth/authorize") {
		if code := mcpConsent.FindSubmatch(data); len(code) > 0 {
			bind("consent", string(code[1]))
		}
		if location, err := url.Parse(response.Header.Get("Location")); err == nil {
			bind("code", location.Query().Get("code"))
		}
	}
	if kind == "trace" {
		bind("trace", response.Header.Get("X-Agentpack-Trace"))
	}
	normalize := strings.NewReplacer(append([]string{url.QueryEscape(escaped), "BASE", escaped, "BASE", rawURL, "BASE"}, r.names...)...)
	for _, key := range mcpResponseHeaders {
		if values := response.Header.Values(key); len(values) > 0 {
			step.Reply.Headers[key] = normalize.Replace(strings.Join(values, " | "))
		}
	}
	if kind == "trace" {
		data = nil
	}
	if len(object) > 0 {
		cleaned, _ := json.Marshal(withoutTailnetIssues(object))
		data = cleaned
	}
	step.Reply.Body = normalize.Replace(string(data))
	r.phases[r.phase] = append(r.phases[r.phase], step)
}

func recordMCPSeed(t *testing.T, store *state.Store) {
	t.Helper()
	if goParityFixtureDir(t) == "" {
		return
	}
	var seed []string
	for _, table := range []string{"users", "auth_sessions", "sessions", "conversation_events", "git_identities", "issues", "issue_counts"} {
		var columns string
		if err := store.DB.QueryRow("SELECT group_concat(name, ',') FROM pragma_table_info(?)", table).Scan(&columns); err != nil {
			t.Fatal(err)
		}
		seed = append(seed, goParitySeedRows(t, store.DB, table, columns)...)
	}
	recordGoParity(t, "seed.json", seed)
}

func recordMCPDay(t *testing.T, home, day string) {
	t.Helper()
	if goParityFixtureDir(t) == "" {
		return
	}
	db, err := sqlite.OpenPlain(filepath.Join(home, "logs", day+".db"), sqlite.PlainOptions{})
	if err != nil {
		t.Fatal(err)
	}
	defer db.Close()
	columns := "id,ts,duration_us,trace_id,span_id,node_id,proc,kind,name,level,status,error_trace,session_id,user,fingerprint,stack,attrs"
	recordGoParity(t, "issue.json", goParitySeedRows(t, db, "events", columns))
}
