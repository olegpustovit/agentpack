package crew

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"net/http"
	"net/http/httptest"
	"strconv"
	"strings"
	"testing"
	"time"

	runtimecrew "github.com/olegpustovit/agentpack/internal/crew"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state"
)

type fakeHost struct {
	forward      func(http.ResponseWriter, *http.Request, string)
	beforePrompt func(context.Context, runtimecrew.Binding)
	launch       func(context.Context, state.CrewAgent, string, runtimecrew.Binding) (runtimecrew.Result, error)
	admitted     chan []runtimecrew.Image
	sessionID    string
	steer        func(state.CrewBuild, string, string) state.CrewSteer
}

func (f *fakeHost) CrewCaughtUp() bool { return true }
func (f *fakeHost) SteerCrewBuild(_ context.Context, _ string, build state.CrewBuild, queueID, text string) state.CrewSteer {
	if f.steer == nil {
		return state.CrewSteer{SessionID: build.SessionID, Status: "failed", Error: "no steer fixture"}
	}
	return f.steer(build, queueID, text)
}
func (f *fakeHost) ForwardCrew(w http.ResponseWriter, r *http.Request, node string) {
	f.forward(w, r, node)
}
func (f *fakeHost) PickCrewHarness(_ context.Context, a state.CrewAgent, _ state.CrewThread) (string, string, string, error) {
	harness, model := a.Harness, a.Model
	if harness == "" {
		harness = "claude"
	}
	if model == "" {
		model = "default-model"
	}
	return harness, model, "fixture", nil
}

func (f *fakeHost) RunCrewTurn(ctx context.Context, a state.CrewAgent, _, model string, admit func(context.Context, string, string) (string, []runtimecrew.Image, error), b runtimecrew.Binding) (runtimecrew.Result, error) {
	if f.beforePrompt != nil {
		f.beforePrompt(ctx, b)
	}
	prompt, images, err := admit(ctx, f.sessionID, model)
	if err != nil {
		return runtimecrew.Result{}, err
	}
	if f.admitted != nil {
		f.admitted <- images
	}
	return f.launch(ctx, a, prompt, b)
}

func ok(t *testing.T, err error) {
	t.Helper()
	if err != nil {
		t.Fatal(err)
	}
}

func fixture(t *testing.T, n int) (*Service, *fakeHost, *http.ServeMux, state.CrewThread, []string) {
	t.Helper()
	ctx := t.Context()
	store, err := state.Open(t.TempDir())
	ok(t, err)
	t.Cleanup(func() { ok(t, store.Close()) })
	host := &fakeHost{}
	_, err = store.DB.Exec("INSERT INTO users(email,incarnation,role) VALUES ('owner@example.com','owner','owner'),('other@example.com','other','owner'),('member@example.com','member','member')")
	ok(t, err)
	var ids []string
	for i := range n {
		a, err := store.SaveCrewAgent(ctx, "owner", state.CrewAgent{Name: string(rune('A' + i)), Harness: "claude", Model: "fake", Job: "Review the release"})
		ok(t, err)
		ids = append(ids, a.ID)
	}
	thread, err := store.SaveCrewThread(ctx, "owner", state.CrewThread{Title: "Release"}, ids)
	ok(t, err)
	service := New(store, host, nil)
	mux := http.NewServeMux()
	service.Register(mux, &WakeScheduler{})
	return service, host, mux, thread, ids
}

func request(mux http.Handler, method, path, body, account, kind string) *httptest.ResponseRecorder {
	r := httptest.NewRequest(method, path, strings.NewReader(body))
	r = r.WithContext(session.WithActor(r.Context(), session.Actor{Kind: kind, Incarnation: account, User: account + "@example.com"}))
	w := httptest.NewRecorder()
	mux.ServeHTTP(w, r)
	return w
}

func status(t *testing.T, w *httptest.ResponseRecorder, want int) {
	t.Helper()
	if w.Code != want {
		t.Fatalf("status %d, want %d: %s", w.Code, want, w.Body.String())
	}
}

func TestCrewRoutesAreOwnerOnly(t *testing.T) {
	_, _, mux, thread, _ := fixture(t, 1)
	p := "/api/crew/threads/" + thread.ID
	status(t, request(mux, "GET", "/api/crew/agents", "", "owner", "browser"), 200)
	for _, call := range [][2]string{
		{"GET", "/api/crew/agents"}, {"POST", "/api/crew/agents"}, {"GET", "/api/crew/threads"}, {"POST", p + "/items"},
		{"GET", "/api/crew/memories"}, {"POST", "/api/crew/wakes"},
	} {
		status(t, request(mux, call[0], call[1], "{}", "member", "browser"), 404)
		status(t, request(mux, call[0], call[1], "{}", "", "browser"), 404)
	}
}

func TestCrewThreadHarnessPatch(t *testing.T) {
	_, _, mux, thread, _ := fixture(t, 1)
	p := "/api/crew/threads/" + thread.ID
	patch := func(body string) *httptest.ResponseRecorder {
		return request(mux, "PATCH", p, body, "owner", "browser")
	}
	status(t, patch(`{"harness":"codex"}`), 400)
	status(t, patch(fmt.Sprintf(`{"rev":%d,"harness":"unknown"}`, thread.Rev)), 400)
	w := patch(fmt.Sprintf(`{"rev":%d,"harness":"codex","model":"gpt-5.4"}`, thread.Rev))
	status(t, w, 200)
	var got threadResponse
	ok(t, json.Unmarshal(w.Body.Bytes(), &got))
	if got.Harness != "codex" || got.Model != "gpt-5.4" || got.Rev != thread.Rev+1 || got.Title != thread.Title || len(got.Members) != 1 {
		t.Fatalf("updated thread: %+v", got)
	}
	fetched := request(mux, "GET", p, "", "owner", "browser")
	status(t, fetched, 200)
	if fetched.Body.String() != w.Body.String() {
		t.Fatalf("GET and PATCH thread responses differ")
	}
	status(t, patch(fmt.Sprintf(`{"rev":%d,"harness":"claude"}`, thread.Rev)), 409)
	w = patch(fmt.Sprintf(`{"rev":%d,"title":"Keep selection"}`, got.Rev))
	status(t, w, 200)
	ok(t, json.Unmarshal(w.Body.Bytes(), &got))
	if got.Harness != "codex" || got.Model != "gpt-5.4" {
		t.Fatalf("ordinary patch lost selection: %+v", got)
	}
	w = patch(fmt.Sprintf(`{"rev":%d,"harness":"","model":""}`, got.Rev))
	status(t, w, 200)
	var cleared map[string]any
	ok(t, json.Unmarshal(w.Body.Bytes(), &cleared))
	if cleared["harness"] != "" || cleared["model"] != "" {
		t.Fatalf("reset should return empty selection fields")
	}
}

func TestCrewItemsOpenOnTheLatestPage(t *testing.T) {
	s, _, mux, thread, _ := fixture(t, 1)
	for i := range 201 {
		_, err := s.store.AppendItem(t.Context(), "owner", state.CrewItem{ThreadID: thread.ID, AuthorKind: "owner", AuthorID: "owner", Kind: "message", Body: jsonBody(map[string]string{"text": "hi"}), OpID: strconv.Itoa(i)})
		ok(t, err)
	}
	for query, want := range map[string][2]int64{"": {2, 201}, "?after=0&limit=1": {1, 1}, "?after=200": {201, 201}} {
		w := request(mux, "GET", "/api/crew/threads/"+thread.ID+"/items"+query, "", "owner", "browser")
		status(t, w, 200)
		var page struct {
			Items []struct{ Seq int64 } `json:"items"`
		}
		ok(t, json.Unmarshal(w.Body.Bytes(), &page))
		if len(page.Items) == 0 || page.Items[0].Seq != want[0] || page.Items[len(page.Items)-1].Seq != want[1] {
			t.Fatalf("%q: want seq %v, got %d items", query, want, len(page.Items))
		}
	}
}

func start(t *testing.T, s *Service) {
	t.Helper()
	ctx, cancel := context.WithCancel(t.Context())
	done := make(chan struct{})
	go func() { defer close(done); s.Run(ctx) }()
	t.Cleanup(func() {
		cancel()
		select {
		case <-done:
		case <-time.After(5 * time.Second):
			t.Error("dispatcher did not stop")
		}
	})
}

func waitStatus(t *testing.T, s *Service, id, want string) state.CrewTurn {
	t.Helper()
	var turn state.CrewTurn
	for end := time.Now().Add(5 * time.Second); time.Now().Before(end); {
		var err error
		turn, err = s.store.CrewTurn(t.Context(), "owner", id)
		ok(t, err)
		if turn.Status == want {
			return turn
		}
		time.Sleep(10 * time.Millisecond)
	}
	t.Fatalf("turn %s status %s, want %s", id, turn.Status, want)
	return turn
}

func TestCrewRoutingTable(t *testing.T) {
	for _, tc := range []struct {
		name      string
		to        []string
		reply     state.CrewItem
		questions []state.CrewItem
		want      string
		invalid   bool
	}{
		{name: "explicit over reply and question", to: []string{"explicit"}, reply: state.CrewItem{AuthorKind: "agent", AuthorID: "reply"}, questions: []state.CrewItem{{AuthorID: "asker"}}, want: "explicit"},
		{name: "reply over question", reply: state.CrewItem{AuthorKind: "agent", AuthorID: "reply"}, questions: []state.CrewItem{{AuthorID: "asker"}}, want: "reply"},
		{name: "question over lead", reply: state.CrewItem{AuthorKind: "owner", AuthorID: "owner"}, questions: []state.CrewItem{{AuthorID: "asker"}}, want: "asker"},
		{name: "lead", want: "lead"},
		{name: "no fanout", to: []string{"one", "two"}, invalid: true},
	} {
		t.Run(tc.name, func(t *testing.T) {
			got, err := routeAgent(tc.to, tc.reply, tc.questions, "lead")
			if got != tc.want || errors.Is(err, state.ErrCrewInvalid) != tc.invalid {
				t.Fatalf("route=%q %v", got, err)
			}
		})
	}
}

func TestCrewPostReplayReceiptAndIsolation(t *testing.T) {
	s, h, mux, thread, _ := fixture(t, 1)
	h.launch = func(_ context.Context, _ state.CrewAgent, prompt string, _ runtimecrew.Binding) (runtimecrew.Result, error) {
		if !strings.Contains(prompt, "Review the release") || !strings.Contains(prompt, "hello") || !strings.Contains(prompt, "[label](/sessions/NODE/SESSION)") || !strings.Contains(prompt, "tools.list_sessions") {
			t.Error("missing prompt inputs")
		}
		tokens := int64(42)
		return runtimecrew.Result{Message: "Ready", SessionID: "scratch", Usage: runtimecrew.Usage{Used: &tokens}}, nil
	}
	start(t, s)
	p := "/api/crew/threads/" + thread.ID
	for _, path := range []string{p, p + "/items", p + "/turns/unknown/receipt"} {
		status(t, request(mux, "GET", path, "", "other", "browser"), 404)
	}
	status(t, request(mux, "POST", p+"/stop", "", "other", "browser"), 404)
	post := func(op, text string) postResult {
		w := request(mux, "POST", p+"/items", string(jsonBody(postInput{OpID: op, Text: text})), "owner", "browser")
		status(t, w, 200)
		var out postResult
		ok(t, json.Unmarshal(w.Body.Bytes(), &out))
		return out
	}
	first := post("first", "hello")
	turn := waitStatus(t, s, first.Turn.ID, "completed")
	if again := post("first", "hello"); again.Turn.ID != first.Turn.ID || again.Item.ID != first.Item.ID {
		t.Fatal("replay diverged")
	}
	status(t, request(mux, "POST", p+"/items", `{"op_id":"first","text":"different"}`, "owner", "browser"), 409)
	w := request(mux, "GET", p+"/turns/"+turn.ID+"/receipt", "", "owner", "browser")
	status(t, w, 200)
	if !strings.Contains(w.Body.String(), `"used":42`) || strings.Contains(w.Body.String(), "Ready") {
		t.Fatalf("receipt: %s", w.Body.String())
	}
	// No daily reply cap: a second post gets its own reply.
	waitStatus(t, s, post("second", "again").Turn.ID, "completed")
	items, _, err := s.store.CrewItems(t.Context(), "owner", thread.ID, 0, 20)
	ok(t, err)
	if len(items) != 4 || items[1].Kind != "message" || itemText(items[1]) != "Ready" || itemText(items[3]) != "Ready" {
		t.Fatalf("unexpected items: %+v", items)
	}
}

func TestCrewFollowUpAcknowledgedWhileTurnRuns(t *testing.T) {
	s, h, mux, thread, ids := fixture(t, 1)
	running := make(chan struct{})
	release := make(chan struct{})
	h.launch = func(ctx context.Context, _ state.CrewAgent, prompt string, _ runtimecrew.Binding) (runtimecrew.Result, error) {
		select {
		case <-running:
			if !strings.Contains(prompt, "Preserve the follow-up text.") {
				t.Error("follow-up text missing from its turn")
			}
			return runtimecrew.Result{Message: "Follow-up processed."}, nil
		default:
			close(running)
		}
		select {
		case <-release:
		case <-ctx.Done():
		}
		return runtimecrew.Result{Message: "First turn completed."}, nil
	}
	start(t, s)
	p := "/api/crew/threads/" + thread.ID + "/items"
	post := func(in postInput) postResult {
		w := request(mux, "POST", p, string(jsonBody(in)), "owner", "browser")
		status(t, w, 200)
		var result postResult
		ok(t, json.Unmarshal(w.Body.Bytes(), &result))
		if result.Turn == nil {
			t.Fatal("post did not enqueue a turn")
		}
		return result
	}
	first := post(postInput{OpID: "first", Text: "Start work"})
	select {
	case <-running:
	case <-time.After(5 * time.Second):
		t.Fatal("turn never launched")
	}
	in := postInput{OpID: "second", Text: "Preserve the follow-up text.", To: ids, ReplyTo: first.Item.Seq}
	second := post(in)
	assertReplay := func() {
		t.Helper()
		if replay := post(in); replay.Item.ID != second.Item.ID || replay.Turn.ID != second.Turn.ID {
			t.Fatal("replay diverged")
		}
	}
	assertReplay()
	if second.Turn.Status != "queued" || second.Turn.AgentID != ids[0] {
		t.Fatalf("follow-up routing: %+v", second.Turn)
	}
	readItems := func() []itemResponse {
		w := request(mux, "GET", p, "", "owner", "browser")
		status(t, w, 200)
		var page struct{ Items []itemResponse }
		ok(t, json.Unmarshal(w.Body.Bytes(), &page))
		return page.Items
	}
	items := readItems()
	if len(items) != 3 || itemText(items[1].CrewItem) != in.Text || items[1].ReplyTo != in.ReplyTo ||
		items[2].Kind != "notice" || items[2].AuthorKind != "system" || items[2].ReplyTo != second.Item.Seq ||
		itemText(items[2].CrewItem) != "Follow-up received." {
		t.Fatalf("items while first turn was running: %+v", items)
	}
	close(release)
	waitStatus(t, s, second.Turn.ID, "completed")
	assertReplay()
	if items := readItems(); len(items) != 5 || itemText(items[4].CrewItem) != "Follow-up processed." {
		t.Fatalf("items after both turns completed: %+v", items)
	}
}

func TestCrewFollowUpSteersTheRoutedAgentsBuildOnce(t *testing.T) {
	s, h, _, thread, ids := fixture(t, 2)
	ctx := t.Context()
	build, err := s.store.AppendItem(ctx, "owner", state.CrewItem{
		ThreadID: thread.ID, AuthorKind: "agent", AuthorID: ids[1], Kind: "build", OpID: "build:active",
		Body: jsonBody(state.CrewBuild{SessionID: "active-build", Machine: "peer", Title: "Disk fix", State: "working"}),
	})
	ok(t, err)
	delivered := map[string][]string{} // queue ID -> texts the coordinator received
	h.steer = func(b state.CrewBuild, queueID, text string) state.CrewSteer {
		if b.SessionID != "active-build" || b.Machine != "peer" {
			t.Errorf("steered the wrong Build: %+v", b)
		}
		delivered[queueID] = append(delivered[queueID], text)
		switch {
		case strings.Contains(text, "unreachable"):
			return state.CrewSteer{SessionID: b.SessionID, Title: b.Title, Status: "failed", Error: "session unavailable"}
		case strings.Contains(text, "later"):
			return state.CrewSteer{SessionID: b.SessionID, Title: b.Title, Status: "queued"}
		}
		return state.CrewSteer{SessionID: b.SessionID, Title: b.Title, Status: "steered"}
	}
	post := func(op, agent, text string) postResult {
		t.Helper()
		result, err := s.post(ctx, "owner", thread.ID, postInput{OpID: op, Text: text, To: []string{agent}})
		ok(t, err)
		return result
	}
	after := func(result postResult) []state.CrewItem {
		t.Helper()
		items, _, err := s.store.CrewItems(ctx, "owner", thread.ID, result.Item.Seq, 5)
		ok(t, err)
		return items
	}
	prompt := func(result postResult) string {
		t.Helper()
		turn, err := s.store.CrewTurn(ctx, "owner", result.Turn.ID)
		ok(t, err)
		agent, err := s.store.CrewAgent(ctx, "owner", turn.AgentID)
		ok(t, err)
		text, _, err := s.prompt(ctx, state.CrewPendingTurn{Account: "owner", CrewTurn: turn}, agent)
		ok(t, err)
		return text
	}

	// Idle Crew turn: the agent's own reply is the acknowledgment, so no generic notice; replays deliver once.
	urgent := post("urgent", ids[1], "Stop, that's a bad idea. Keep the disk on C: and cap its size.")
	for range 2 {
		if replay := post("urgent", ids[1], "Stop, that's a bad idea. Keep the disk on C: and cap its size."); replay.Turn.ID != urgent.Turn.ID {
			t.Fatal("replay made another turn")
		}
	}
	got := delivered["crew-followup-"+urgent.Item.ID]
	if len(delivered) != 1 || len(got) != 1 || !strings.Contains(got[0], "Keep the disk on C:") || !strings.Contains(got[0], "relayed by B") {
		t.Fatalf("coordinator received %q", delivered)
	}
	if items := after(urgent); len(items) != 0 {
		t.Fatalf("generic notice beside the agent's acknowledgment: %+v", items)
	}
	if text := prompt(urgent); !strings.Contains(text, "it reached the running Build now") || !strings.Contains(text, "Do not send it to the Build again") || !strings.Contains(text, "Keep the disk on C:") {
		t.Fatalf("prompt does not report the delivery: %s", text)
	}

	// Each follow-up is its own delivery and reports its own outcome.
	queued := post("queued", ids[1], "Do this later: tidy the logs.")
	failed := post("failed", ids[1], "unreachable check")
	if len(delivered) != 3 {
		t.Fatalf("deliveries %q", delivered)
	}
	if text := prompt(queued); !strings.Contains(text, "it is queued") {
		t.Fatalf("queued prompt: %s", text)
	}
	if text := prompt(failed); !strings.Contains(text, "it did not reach the Build (session unavailable)") || !strings.Contains(text, "say so plainly") {
		t.Fatalf("failed prompt: %s", text)
	}

	// Another agent's post is not the Build's business.
	if post("other-agent", ids[0], "Check the release"); len(delivered) != 3 {
		t.Fatalf("steered another agent's post: %q", delivered)
	}

	// Running Crew turn: its reply comes later, so a factual notice says what happened now.
	s.active[thread.ID] = activeTurn{}
	running := post("running", ids[1], "Use the 64 GB cap.")
	if items := after(running); len(items) != 1 || items[0].Kind != "notice" || items[0].ReplyTo != running.Item.Seq || itemText(items[0]) != "Passed to Build “Disk fix” now." {
		t.Fatalf("notice during a running turn: %+v", items)
	}
	post("running", ids[1], "Use the 64 GB cap.")
	if items := after(running); len(items) != 1 || len(delivered) != 4 {
		t.Fatalf("replay during a running turn: %+v %q", items, delivered)
	}
	delete(s.active, thread.ID)

	_, err = s.store.AppendItem(ctx, "owner", state.CrewItem{
		ThreadID: thread.ID, AuthorKind: "system", Kind: "build", OpID: "result:" + build.ID, ReplyTo: build.Seq,
		Body: jsonBody(state.CrewBuild{SessionID: "active-build", AgentID: ids[1], State: "finished"}),
	})
	ok(t, err)
	if post("finished-build", ids[1], "Thanks"); len(delivered) != 4 {
		t.Fatalf("steered a finished Build: %q", delivered)
	}
}

func TestCrewPromptUsesMembershipAndMemoriesAtAdmission(t *testing.T) {
	s, h, mux, thread, ids := fixture(t, 1)
	peer, err := s.store.SaveCrewAgent(t.Context(), "owner", state.CrewAgent{Name: "Peer"})
	ok(t, err)
	private := saveMemory(t, s.memory, "owner", "agent", ids[0], "preference", "Private preference", true)
	forgotten := saveMemory(t, s.memory, "owner", "thread", thread.ID, "preference", "Forgotten preference", true)
	shared := saveMemory(t, s.memory, "owner", "thread", thread.ID, "preference", "Shared preference", true)
	path := "/api/crew/threads/" + thread.ID
	h.beforePrompt = func(_ context.Context, _ runtimecrew.Binding) {
		w := request(mux, "PATCH", path, fmt.Sprintf(`{"agents":[%q,%q],"rev":%d}`, ids[0], peer.ID, thread.Rev), "owner", "browser")
		if w.Code != http.StatusOK {
			t.Errorf("membership update: %d %s", w.Code, w.Body)
		}
		w = request(mux, "PATCH", memoryPath+"/"+forgotten.ID, `{"op":"forget"}`, "owner", "browser")
		if w.Code != http.StatusOK {
			t.Errorf("Forget: %d %s", w.Code, w.Body)
		}
	}
	h.launch = func(_ context.Context, _ state.CrewAgent, prompt string, _ runtimecrew.Binding) (runtimecrew.Result, error) {
		if !strings.Contains(prompt, shared.Text) || strings.Contains(prompt, private.Text) || strings.Contains(prompt, forgotten.Text) {
			t.Error("prompt did not reflect the committed memory visibility")
		}
		return runtimecrew.Result{Message: "Ready"}, nil
	}
	start(t, s)
	w := request(mux, "POST", path+"/items", `{"op_id":"prompt","text":"Check preferences"}`, "owner", "browser")
	status(t, w, http.StatusOK)
	var post postResult
	ok(t, json.Unmarshal(w.Body.Bytes(), &post))
	waitStatus(t, s, post.Turn.ID, "completed")
	w = request(mux, "GET", path+"/turns/"+post.Turn.ID+"/receipt", "", "owner", "browser")
	status(t, w, http.StatusOK)
	body := w.Body.String()
	if !strings.Contains(body, shared.ID) || strings.Contains(body, private.ID) || strings.Contains(body, forgotten.ID) {
		t.Fatalf("stale memory receipt: %s", body)
	}
}

func TestCrewStopRevokesAttemptAndDiscardsLateOutput(t *testing.T) {
	s, h, mux, thread, _ := fixture(t, 1)
	running := make(chan runtimecrew.Binding, 1)
	h.launch = func(ctx context.Context, _ state.CrewAgent, _ string, b runtimecrew.Binding) (runtimecrew.Result, error) {
		running <- b
		<-ctx.Done()
		return runtimecrew.Result{Message: "Late"}, nil
	}
	start(t, s)
	p := "/api/crew/threads/" + thread.ID
	status(t, request(mux, "POST", p+"/items", `{"op_id":"first","text":"start"}`, "owner", "browser"), 200)
	var b runtimecrew.Binding
	select {
	case b = <-running:
	case <-time.After(5 * time.Second):
		t.Fatal("turn never launched")
	}
	if !s.ValidateCrewTurn(t.Context(), b) {
		t.Fatal("running attempt refused")
	}
	status(t, request(mux, "GET", p+"/progress", "", "owner", "browser"), 204)
	for _, text := range []string{"Connecting to the VM", "Checking the service logs"} {
		update := runtimecrew.ProgressUpdate{Text: text}
		_, err := s.CallCrewTool(t.Context(), b, "report_progress", jsonBody(update))
		ok(t, err)
		w := request(mux, "GET", p+"/progress", "", "owner", "browser")
		status(t, w, 200)
		var got struct {
			TurnID string `json:"turn_id"`
			Text   string `json:"text"`
		}
		ok(t, json.Unmarshal(w.Body.Bytes(), &got))
		if got.TurnID != b.TurnID || got.Text != text {
			t.Fatalf("progress: %+v", got)
		}
	}
	_, progressErr := s.CallCrewTool(t.Context(), b, "report_progress", jsonBody(runtimecrew.ProgressUpdate{Text: strings.Repeat("a", 101)}))
	if !errors.Is(progressErr, state.ErrCrewInvalid) {
		t.Fatalf("oversized progress: %v", progressErr)
	}
	status(t, request(mux, "GET", p+"/progress", "", "other", "browser"), 404)
	status(t, request(mux, "POST", p+"/items", `{"op_id":"second","text":"wait"}`, "owner", "browser"), 200)
	status(t, request(mux, "POST", p+"/stop", "", "owner", "browser"), 204)
	status(t, request(mux, "GET", p+"/progress", "", "owner", "browser"), 204)
	if _, err := s.CallCrewTool(t.Context(), b, "report_progress", jsonBody(runtimecrew.ProgressUpdate{Text: "Late"})); !errors.Is(err, state.ErrCrewNotFound) {
		t.Fatalf("late progress: %v", err)
	}
	if s.ValidateCrewTurn(t.Context(), b) {
		t.Fatal("stopped attempt remained valid")
	}
	if _, err := s.CallCrewTool(t.Context(), b, "ask_owner", jsonBody(map[string]string{"question": "Late?"})); !errors.Is(err, state.ErrCrewNotFound) {
		t.Fatalf("late tool: %v", err)
	}
	waitStatus(t, s, b.TurnID, "canceled")
	turns, err := s.store.CrewTurns(t.Context(), "owner", thread.ID, "canceled")
	ok(t, err)
	if len(turns) != 2 {
		t.Fatalf("canceled %d turns", len(turns))
	}
	s.mu.Lock()
	active := s.active[thread.ID]
	s.mu.Unlock()
	if active.binding.Valid() {
		deadline := time.Now().Add(time.Second)
		for active.binding.Valid() && time.Now().Before(deadline) {
			time.Sleep(time.Millisecond)
			s.mu.Lock()
			active = s.active[thread.ID]
			s.mu.Unlock()
		}
	}
	if active.binding.Valid() {
		t.Fatal("canceled runtime did not drain")
	}
	items, _, err := s.store.CrewItems(t.Context(), "owner", thread.ID, 0, 10)
	ok(t, err)
	if len(items) != 3 || items[2].Kind != "notice" {
		t.Fatalf("late item: %+v", items)
	}
}

func TestCrewChainCapContinueAndCycle(t *testing.T) {
	s, h, mux, thread, ids := fixture(t, 5)
	h.launch = func(ctx context.Context, a state.CrewAgent, _ string, b runtimecrew.Binding) (runtimecrew.Result, error) {
		idx := int(a.Name[0] - 'A')
		handoff := func(to string) error {
			_, err := s.CallCrewTool(ctx, b, "handoff", jsonBody(transfer{To: to, Objective: "Next", DoneWhen: "Done"}))
			return err
		}
		if idx == 1 && !errors.Is(handoff(ids[0]), state.ErrCrewConflict) {
			t.Error("cycle accepted")
		}
		if idx < 4 {
			return runtimecrew.Result{}, handoff(ids[idx+1])
		}
		return runtimecrew.Result{Message: "Continued"}, nil
	}
	start(t, s)
	p := "/api/crew/threads/" + thread.ID
	status(t, request(mux, "POST", p+"/items", `{"op_id":"chain","text":"start chain"}`, "owner", "browser"), 200)
	var capped state.CrewTurn
	for end := time.Now().Add(5 * time.Second); time.Now().Before(end); {
		turns, err := s.store.CrewTurns(t.Context(), "owner", thread.ID, "completed")
		ok(t, err)
		if len(turns) == 4 {
			capped = turns[3]
			break
		}
		time.Sleep(10 * time.Millisecond)
	}
	if capped.ChainDepth != 4 {
		t.Fatalf("chain did not stop after four: %+v", capped)
	}
	notice, err := s.store.CrewChainNotice(t.Context(), "owner", thread.ID)
	ok(t, err)
	if itemText(notice) != "Stopped after 4 turns" {
		t.Fatal(itemText(notice))
	}
	w := request(mux, "POST", p+"/continue", "", "owner", "browser")
	status(t, w, 200)
	var out postResult
	ok(t, json.Unmarshal(w.Body.Bytes(), &out))
	waitStatus(t, s, out.Turn.ID, "completed")
	status(t, request(mux, "POST", p+"/continue", "", "owner", "browser"), 200)
	turns, err := s.store.CrewTurns(t.Context(), "owner", thread.ID, "")
	ok(t, err)
	if len(turns) != 5 || turns[4].ChainDepth != 1 {
		t.Fatalf("continuation: %+v", turns)
	}
}

// The host refuses requests that already arrived over the mesh (TestForwardCrewRefusesOnlyPeerTransport);
// a chat a peer started still reaches the owner from its own tools.
func TestCrewForwardToThreadOwner(t *testing.T) {
	s, h, mux, thread, _ := fixture(t, 1)
	_, err := s.store.DB.Exec("UPDATE crew_threads SET node_id='remote' WHERE id=?", thread.ID)
	ok(t, err)
	count := 0
	h.forward = func(w http.ResponseWriter, r *http.Request, node string) {
		count++
		if node != "remote" || Account(r) != "owner" {
			t.Errorf("wrong forwarding target: %s %s %s", node, Account(r), r.Method)
		}
		w.WriteHeader(204)
	}
	p := "/api/crew/threads/" + thread.ID
	status(t, request(mux, "GET", p, "", "owner", "browser"), 200)
	status(t, request(mux, "GET", p+"/progress", "", "owner", "browser"), 204)
	status(t, request(mux, "POST", p+"/stop", "", "owner", "browser"), 204)
	status(t, request(mux, "POST", p+"/stop", "", "owner", "peer"), 204)
	if count != 3 {
		t.Fatalf("count=%d", count)
	}
}

func TestCrewQuestionAnswerReplay(t *testing.T) {
	s, h, mux, thread, _ := fixture(t, 1)
	h.launch = func(ctx context.Context, _ state.CrewAgent, prompt string, b runtimecrew.Binding) (runtimecrew.Result, error) {
		// The second trigger is the explicit answer, even though its history includes the first post.
		if strings.Contains(prompt, `"kind":"answer"`) {
			return runtimecrew.Result{Message: "Thank you"}, nil
		}
		_, err := s.CallCrewTool(ctx, b, "ask_owner", jsonBody(map[string]string{"question": "Proceed?"}))
		return runtimecrew.Result{}, err
	}
	start(t, s)
	p := "/api/crew/threads/" + thread.ID
	w := request(mux, "POST", p+"/items", `{"op_id":"post","text":"do this"}`, "owner", "browser")
	status(t, w, 200)
	var out postResult
	ok(t, json.Unmarshal(w.Body.Bytes(), &out))
	waitStatus(t, s, out.Turn.ID, "needs_you")
	asks, err := s.store.CrewOpenQuestions(t.Context(), "owner", thread.ID)
	ok(t, err)
	if len(asks) != 1 {
		t.Fatalf("questions: %+v", asks)
	}
	p += "/items/2/answer"
	for range 2 {
		status(t, request(mux, "POST", p, `{"op_id":"answer","value":"yes"}`, "owner", "browser"), 200)
	}
	status(t, request(mux, "POST", p, `{"op_id":"answer-again","value":"yes"}`, "owner", "browser"), 409)
	turns, err := s.store.CrewTurns(t.Context(), "owner", thread.ID, "")
	ok(t, err)
	if len(turns) != 2 {
		t.Fatalf("answer spawned %d turns", len(turns))
	}
	waitStatus(t, s, turns[1].ID, "completed")
}

func TestCrewPromptTailAndBuildReceipt(t *testing.T) {
	s, _, _, thread, ids := fixture(t, 1)
	ctx := t.Context()
	add := func(kind, key string, body json.RawMessage) {
		_, err := s.store.AppendItem(ctx, "owner", state.CrewItem{ThreadID: thread.ID, AuthorKind: "system", Kind: kind, OpID: key, Body: body})
		ok(t, err)
	}
	add("message", "old", jsonBody(map[string]string{"text": "Excluded older post " + strings.Repeat("a", 9<<10)}))
	add("message", "recent", jsonBody(map[string]string{"text": "Latest post " + strings.Repeat("b", 9<<10)}))
	add("memory", "memory", jsonBody(map[string]string{"text": "memory text must stay out"}))
	add("memory_used", "used", jsonBody(map[string]string{"text": "memory reference must stay out"}))
	add("build", "build", jsonBody(map[string]string{"session_id": "build-1", "title": "Verification", "state": "finished", "result": "Build passed"}))
	saved, err := s.post(ctx, "owner", thread.ID, postInput{OpID: "owner", Text: "Wrap up"})
	ok(t, err)
	turn, err := s.store.CrewTurn(ctx, "owner", saved.Turn.ID)
	ok(t, err)
	agent, err := s.store.CrewAgent(ctx, "owner", ids[0])
	ok(t, err)
	prompt, receipt, err := s.prompt(ctx, state.CrewPendingTurn{Account: "owner", CrewTurn: turn}, agent)
	ok(t, err)
	if !strings.Contains(prompt, "Latest post") || !strings.Contains(prompt, "Build passed") || !strings.Contains(prompt, "Wrap up") || strings.Contains(prompt, "Excluded older post") || strings.Contains(prompt, "must stay out") {
		t.Error("prompt supplied the wrong inputs")
	}
	if receipt.PostsCount != 1 || receipt.PostsBytes > 16<<10 || len(receipt.Results) != 1 || receipt.Results[0].SessionID != "build-1" || receipt.Trigger.Seq != turn.TriggerSeq {
		t.Fatalf("unexpected receipt: %+v", receipt)
	}
}

func TestCrewAttachmentReachesTheTurnItStarts(t *testing.T) {
	s, h, mux, thread, _ := fixture(t, 1)
	s.WithHome(t.TempDir())
	h.admitted = make(chan []runtimecrew.Image, 1)
	h.launch = func(context.Context, state.CrewAgent, string, runtimecrew.Binding) (runtimecrew.Result, error) {
		return runtimecrew.Result{Message: "Seen"}, nil
	}
	start(t, s)
	p := "/api/crew/threads/" + thread.ID
	png := "\x89PNG\r\n\x1a\nimage"
	up := request(mux, "POST", p+"/blobs", png, "owner", "browser")
	status(t, up, http.StatusOK)
	var blob struct{ Sha string }
	ok(t, json.Unmarshal(up.Body.Bytes(), &blob))
	got := request(mux, "GET", p+"/blobs/"+blob.Sha, "", "owner", "browser")
	status(t, got, http.StatusOK)
	if got.Body.String() != png {
		t.Fatal("attachment bytes differ")
	}
	status(t, request(mux, "GET", p+"/blobs/"+blob.Sha, "", "member", "browser"), http.StatusNotFound)
	missing := fmt.Sprintf(`{"op_id":"missing","images":[{"sha":%q}]}`, strings.Repeat("0", 64))
	status(t, request(mux, "POST", p+"/items", missing, "owner", "browser"), http.StatusBadRequest)
	sent := fmt.Sprintf(`{"op_id":"picture","images":[{"sha":%q,"name":"shot.png","width":2,"height":3}]}`, blob.Sha)
	status(t, request(mux, "POST", p+"/items", sent, "owner", "browser"), http.StatusOK)
	select {
	case images := <-h.admitted:
		if len(images) != 1 || images[0] != (runtimecrew.Image{Sha: blob.Sha, Name: "shot.png", Width: 2, Height: 3}) {
			t.Fatalf("turn images = %+v", images)
		}
	case <-time.After(time.Second):
		t.Fatal("no turn admitted")
	}
}
