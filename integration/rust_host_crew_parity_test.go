package integration

import (
	"encoding/base64"
	"encoding/json"
	"io"
	"net/http"
	"os"
	"path/filepath"
	"regexp"
	"runtime"
	"strconv"
	"strings"
	"testing"
	"time"
	"unicode/utf8"

	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/state"
)

// crewParity sends the same Crew request to a Go and a Rust gateway that
// started from one state.db, and compares what a client sees.
type crewParity struct {
	t                *testing.T
	goHome, rustHome string
	goRecord, rust   network.NodeRecord
	client           *http.Client
	ids              map[string]map[string]string // home -> random ID -> alias, in order of appearance
	normalize        []func(string) string
	observations     []goParityHTTP
	input            *crewReplayInput
	fixtureText      *strings.Replacer
}

var (
	crewRandomID = regexp.MustCompile(`\b[A-Z2-7]{26}\b`)
	crewClock    = regexp.MustCompile(`"(at|created_at|retired_at|expires_at|last_slot|started_at|ended_at)":("[^"]*"|\d+)`)
)

// startCrewParity seeds both homes through seed, which receives the Go store's home before the copy.
func startCrewParity(t *testing.T, node string, seed func(home string)) *crewParity {
	t.Helper()
	host := rustHost(t)
	library := os.Getenv("AGENTPACK_RUST_DB")
	if library == "" || runtime.GOOS == "windows" {
		t.Skip("requires the native DB library and the Unix managed gateway fixture")
	}
	root := t.TempDir()
	isolateCrewHome(t, root)
	p := &crewParity{t: t, goHome: filepath.Join(root, "go"), rustHome: filepath.Join(root, "rust"), client: &http.Client{Timeout: 4 * time.Second}}
	seedCrewThreadWrites(t, p.goHome, node)
	if seed != nil {
		seed(p.goHome)
	}
	p.goRecord, p.rust = startCrewThreadParity(t, root, p.goHome, p.rustHome, host, library)
	p.ids = map[string]map[string]string{p.goHome: {}, p.rustHome: {}}
	t.Cleanup(p.client.CloseIdleConnections)
	return p
}

type crewReplayInput struct {
	Node      string            `json:"node"`
	SQL       []string          `json:"sql"`
	Normalize []string          `json:"normalize,omitempty"`
	Libraries []string          `json:"libraries,omitempty"`
	State     []crewReplayState `json:"state,omitempty"`
	Startup   bool              `json:"startup,omitempty"`
	Tools     string            `json:"tools,omitempty"`
	Preview   bool              `json:"preview,omitempty"`
}

func (p *crewParity) record(node string, seed []string, normalize ...string) {
	p.t.Helper()
	p.recordSetup(crewReplayInput{Node: node, SQL: append(append([]string(nil), crewThreadFixtureSQL...), seed...), Normalize: normalize})
}

func (p *crewParity) recordSetup(input crewReplayInput) {
	p.t.Helper()
	if goParityFixtureDir(p.t) == "" {
		return
	}
	p.input = &input
	p.t.Cleanup(func() {
		if !p.t.Failed() {
			recordGoParity(p.t, "crew.json", p.input)
			if !p.input.Startup {
				recordGoParity(p.t, "http.json", p.observations)
			}
		}
	})
}

type crewReplayState struct {
	Query     string          `json:"query"`
	Want      json.RawMessage `json:"want"`
	AfterHTTP int             `json:"after_http,omitempty"`
}

func (p *crewParity) recordState(store *state.Store, query string) {
	p.t.Helper()
	p.recordStateAfter(store, query, 0)
}

func (p *crewParity) recordStateAfter(store *state.Store, query string, afterHTTP int) {
	p.t.Helper()
	if p.input == nil {
		return
	}
	actual := query
	for id, alias := range p.ids[p.goHome] {
		actual = strings.ReplaceAll(actual, "'"+alias+"'", "'"+id+"'")
	}
	var data string
	if err := store.Reader.QueryRow(actual).Scan(&data); err != nil {
		p.t.Fatal(err)
	}
	p.input.State = append(p.input.State, crewReplayState{query, json.RawMessage(data), afterHTTP})
}

type crewReply struct {
	status      int
	body, ctype string
}

func (p *crewParity) call(record network.NodeRecord, home, method, path, body, who string, header ...string) (crewReply, error) {
	base, query, hasQuery := strings.Cut(path, "?")
	segments := strings.Split(base, "/")
	for id, alias := range p.ids[home] {
		for i, segment := range segments {
			if segment == alias {
				segments[i] = id
			}
		}
	}
	path = strings.Join(segments, "/")
	if hasQuery {
		path += "?" + query
	}
	origin := "http://" + record.Address
	request, err := http.NewRequestWithContext(p.t.Context(), method, origin+path, strings.NewReader(body))
	if err != nil {
		return crewReply{}, err
	}
	if who == "cli" {
		request.Header.Set("Authorization", "Bearer "+record.Secret)
	} else if who != "" {
		request.Header.Set("Origin", origin)
		request.AddCookie(&http.Cookie{Name: "agentpack_session", Value: who})
	}
	for i := 0; i+1 < len(header); i += 2 {
		request.Header.Set(header[i], header[i+1])
	}
	response, err := p.client.Do(request)
	if err != nil {
		return crewReply{}, err
	}
	defer response.Body.Close()
	data, err := io.ReadAll(response.Body)
	if err != nil {
		return crewReply{}, err
	}
	return crewReply{response.StatusCode, string(data), response.Header.Get("Content-Type")}, nil
}

func (p *crewParity) canonical(home string, reply crewReply) crewReply {
	text := strings.ReplaceAll(reply.body, home, "HOME")
	text = crewRandomID.ReplaceAllStringFunc(text, func(id string) string {
		alias, ok := p.ids[home][id]
		if !ok {
			alias = "id-" + strconv.Itoa(len(p.ids[home])+1)
			p.ids[home][id] = alias
		}
		return alias
	})
	text = crewClock.ReplaceAllString(text, `"$1":"AT"`)
	for _, normalize := range p.normalize {
		text = normalize(text)
	}
	reply.body = text
	return reply
}

func (p *crewParity) check(method, path, body, who string, status int, includes string, header ...string) {
	p.t.Helper()
	goDone := make(chan struct{})
	var want crewReply
	var goErr error
	go func() {
		defer close(goDone)
		want, goErr = p.call(p.goRecord, p.goHome, method, path, body, who, header...)
	}()
	got, rustErr := p.call(p.rust, p.rustHome, method, path, body, who, header...)
	<-goDone
	if goErr != nil || rustErr != nil {
		p.t.Fatalf("%s %s: Go %v, Rust %v", method, path, goErr, rustErr)
	}
	want, got = p.canonical(p.goHome, want), p.canonical(p.rustHome, got)
	if p.input != nil {
		request := make(map[string]string)
		if who == "cli" {
			request["Authorization"] = "Bearer $NODE_TOKEN"
		} else if who != "" {
			request["Origin"] = "$ORIGIN"
			request["Cookie"] = "agentpack_session=" + who
		}
		for i := 0; i+1 < len(header); i += 2 {
			request[header[i]] = header[i+1]
		}
		recorded := goParityHTTP{Method: method, Path: path, Request: request, Input: body, Status: want.status, Headers: []string{want.ctype}, Body: []string{want.body}}
		if p.fixtureText != nil {
			recorded.Input = p.fixtureText.Replace(recorded.Input)
			recorded.Body[0] = p.fixtureText.Replace(recorded.Body[0])
		}
		if !utf8.ValidString(recorded.Input) {
			recorded.InputB64 = base64.StdEncoding.EncodeToString([]byte(recorded.Input))
			recorded.Input = ""
		}
		if !utf8.ValidString(recorded.Body[0]) {
			recorded.BodyB64 = base64.StdEncoding.EncodeToString([]byte(recorded.Body[0]))
			recorded.Body = nil
		}
		p.observations = append(p.observations, recorded)
	}
	if want.status != status || got != want || !strings.Contains(got.body, includes) {
		p.t.Fatalf("%s %s expected %d and %q\nGo   %+v\nRust %+v", method, path, status, includes, want, got)
	}
}

// id returns the random ID a home assigned to an alias.
func (p *crewParity) id(home, alias string) string {
	for id, name := range p.ids[home] {
		if name == alias {
			return id
		}
	}
	p.t.Fatalf("no ID for %s", alias)
	return ""
}

// isolateCrewHome keeps every gateway the test starts away from the user's sign-ins.
func isolateCrewHome(t *testing.T, root string) {
	t.Helper()
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	t.Setenv("AGENTPACK_PUBLIC_URL", "")
	for _, name := range []string{"HOME", "USERPROFILE", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME", "XDG_CACHE_HOME",
		"CODEX_HOME", "CLAUDE_CONFIG_DIR", "GROK_HOME", "OPENCODE_DATA_DIR"} {
		t.Setenv(name, filepath.Join(root, "user", strings.ToLower(name)))
	}
}

// crewRunStatus hides a queued turn's later status: Go's turn runtime picks it up and
// fails it without a signed-in agent, while the Rust gateway has no turn runtime yet.
var (
	crewRunStatus = regexp.MustCompile(`"status":"(queued|running|failed)"`)
	crewRunTimes  = regexp.MustCompile(`,"(started_at|ended_at)":"AT"`)
)

func hideCrewRunStatus(text string) string {
	return crewRunTimes.ReplaceAllString(crewRunStatus.ReplaceAllString(text, `"status":"RUN"`), "")
}

func execCrew(t *testing.T, home string, queries ...string) {
	t.Helper()
	store := openCrewThreadStore(t, home)
	for _, query := range queries {
		if _, err := store.DB.Exec(query); err != nil {
			t.Fatal(err)
		}
	}
	if err := store.Close(); err != nil {
		t.Fatal(err)
	}
}

// crewBatch reads the Crew captures after cursor. Background work commits its own
// batches meanwhile: both hosts publish failed requests and background failures to the
// issue tables, and startup records one-time markers in node_settings. It fails unless
// every Crew change is in one batch, and returns that batch (0 when no Crew row
// changed) and the next cursor.
func crewBatch(t *testing.T, store *state.Store, cursor int64) ([]state.Change, int64, int64) {
	t.Helper()
	changes, next, err := store.Replicator().Changes(t.Context(), cursor, nil, 1<<20)
	if err != nil {
		t.Fatal(err)
	}
	var kept []state.Change
	var batch int64
	for _, change := range changes {
		if !strings.HasPrefix(change.Table, "crew_") {
			continue
		}
		if batch != 0 && change.DBVersion != batch {
			t.Fatalf("Crew write used more than one capture batch after %d: %+v", cursor, changes)
		}
		batch = change.DBVersion
		kept = append(kept, change)
	}
	return kept, batch, next
}
