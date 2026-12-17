package gateway

import (
	"bytes"
	"context"
	"crypto/sha256"
	"database/sql"
	"encoding/hex"
	"encoding/json"
	"errors"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"runtime"
	"slices"
	"strings"
	"sync"
	"sync/atomic"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/acp"
	gatewaymcp "github.com/olegpustovit/agentpack/internal/gateway/mcp"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state"
)

func TestChatStartAnswersBeforeTheAgentIsUp(t *testing.T) {
	home := t.TempDir()
	dir := seedFolder(t, home)
	release := make(chan struct{})
	launched := make(chan session.SessionInfo, 1)
	g, _ := identityGateway(t, home, func(_ context.Context, info session.SessionInfo, _ string) (string, error) {
		launched <- info
		<-release
		return info.ID, nil
	})
	defer close(release)
	info, err := g.startSession(context.Background(), session.LocalActor("local"), session.SessionInfo{Directory: dir, Harness: "claude", Mode: "default", Transport: "acp"}, "")
	if err != nil {
		t.Fatal(err)
	}
	if !strings.HasPrefix(info.ID, "session-") || info.ConversationState != "starting" {
		t.Fatalf("start returned %+v", info)
	}
	stored, err := session.StoredSession(context.Background(), g.store.Reader, info.ID)
	if err != nil || stored.ConversationState != "starting" {
		t.Fatalf("starting row: %+v, %v", stored, err)
	}
	select {
	case got := <-launched:
		if got.ID != info.ID {
			t.Fatalf("worker got ID %q, want %q", got.ID, info.ID)
		}
	case <-time.After(time.Second):
		t.Fatal("the launch did not run in the background")
	}
	// The starting row is now the folder's newest recent entry; it must not lock the folder.
	if _, err := g.startSession(context.Background(), session.LocalActor("local"), session.SessionInfo{Directory: dir, Harness: "claude", Mode: "default", Transport: "acp"}, ""); err != nil {
		t.Fatalf("second start while the first is starting: %v", err)
	}
	<-launched
}

func TestFailedChatStartKeepsTheErrorAndRetriesTheFork(t *testing.T) {
	home := t.TempDir()
	dir := seedFolder(t, home)
	var g *Gateway
	g, _ = identityGateway(t, home, func(_ context.Context, info session.SessionInfo, fork string) (string, error) {
		if fork != "source-native-session" {
			t.Errorf("launch forked %q", fork)
		}
		// The worker failed after registering: it ended (and hid) its prompt-less row first.
		if err := session.EndSession(context.Background(), g.store.DB, info.ID, session.TerminalState{ExitCode: 1}); err != nil {
			t.Error(err)
		}
		return "", errors.New("pack sync failed")
	})
	info, err := g.claimChatStart(t.Context(), session.LocalActor("local"), chatStartRequest{
		ID: "session-" + network.RandomToken()[:32], Directory: dir, Harness: "claude", Mode: "default", Transport: "acp", forkSessionID: "source-native-session",
	})
	if err != nil {
		t.Fatal(err)
	}
	g.starting.Wait()
	stored, err := session.StoredSession(context.Background(), g.store.Reader, info.ID)
	if err != nil || stored.EndedAt.IsZero() || stored.ConversationState != "idle" {
		t.Fatalf("failed start not ended: %+v", stored)
	}
	var hidden bool
	var body string
	if err := g.store.Reader.QueryRow("SELECT hidden FROM sessions WHERE id=?", info.ID).Scan(&hidden); err != nil || hidden {
		t.Fatalf("failed start hidden=%v err=%v", hidden, err)
	}
	if err := g.store.Reader.QueryRow("SELECT group_concat(body) FROM conversation_events WHERE session_id=?", info.ID).Scan(&body); err != nil || !strings.Contains(body, "pack sync failed") {
		t.Fatalf("transcript %q, %v", body, err)
	}
	if _, err := g.resumeSession(t.Context(), info.ID, "", ""); err != nil {
		t.Fatal(err)
	}
	g.starting.Wait()
}

func TestGatewayStartEndsLeftoverStartingRows(t *testing.T) {
	home := t.TempDir()
	dir := seedFolder(t, home)
	g, _ := identityGateway(t, home, nil)
	if err := session.UpsertSession(context.Background(), g.store.DB, session.SessionInfo{ID: "session-leftover", Directory: dir, Harness: "claude", Transport: "acp", ConversationState: "starting"}); err != nil {
		t.Fatal(err)
	}
	g.endLeftoverStarts(context.Background())
	stored, err := session.StoredSession(context.Background(), g.store.Reader, "session-leftover")
	if err != nil || stored.EndedAt.IsZero() || stored.ConversationState != "idle" {
		t.Fatalf("leftover start: %+v, %v", stored, err)
	}
}

func TestEndingAChatSettlesAStaleState(t *testing.T) {
	home := t.TempDir()
	dir := seedFolder(t, home)
	g, _ := identityGateway(t, home, nil)
	if err := session.UpsertSession(context.Background(), g.store.DB, session.SessionInfo{ID: "session-busy", Directory: dir, Harness: "claude", Transport: "acp", ConversationState: "needs_you"}); err != nil {
		t.Fatal(err)
	}
	if err := session.EndSession(context.Background(), g.store.DB, "session-busy", session.TerminalState{}); err != nil {
		t.Fatal(err)
	}
	stored, err := session.StoredSession(context.Background(), g.store.Reader, "session-busy")
	if err != nil || stored.ConversationState != "idle" {
		t.Fatalf("ended chat: %+v, %v", stored, err)
	}
}

func TestWorkerThatExitsEarlyReportsItsOwnError(t *testing.T) {
	if runtime.GOOS == "windows" {
		t.Skip("the fixture checks Unix stderr file semantics")
	}
	home := t.TempDir()
	script := filepath.Join(t.TempDir(), "worker")
	body := "#!/bin/sh\ncat >/dev/null\n[ -p /dev/stderr ] && { echo 'stderr is a pipe that dies with the gateway' >&2; exit 1; }\nprintf '          \\n   \\033[1mERROR\\033[0m  \\n          \\n  Acp session/new: Authentication required.\\n' >&2\nexit 1\n"
	if err := os.WriteFile(script, []byte(body), 0o700); err != nil {
		t.Fatal(err)
	}
	_, err := network.StartWorker(context.Background(), home, script, network.WorkerLaunch{Transport: "acp"})
	if err == nil || err.Error() != "Acp session/new: Authentication required." {
		t.Fatalf("start error: %v", err)
	}
}

// stuckChat is a chat whose worker died mid-turn: ended, yet still working with a subagent.
func stuckChat(t *testing.T, g *Gateway, dir, id string) {
	t.Helper()
	ctx := context.Background()
	info := session.SessionInfo{ID: id, Directory: dir, Harness: "claude", Mode: "default", Transport: "acp", AgentSessionID: "agent-1", ConversationState: "working", State: session.TerminalState{Running: true, ExitCode: -1}}
	if err := session.UpsertSession(ctx, g.store.DB, info); err != nil {
		t.Fatal(err)
	}
	if _, err := g.store.DB.Exec(`UPDATE sessions SET ended_at=1,subagents='[{"id":"a"}]' WHERE id=?`, id); err != nil {
		t.Fatal(err)
	}
	appendStoredEvent(t, g, id, "prompt", network.MustRawJSON(map[string]any{"text": map[string]string{"text": "go"}}))
}

// appendStoredEvent logs an event as a worker that died right after would have.
func appendStoredEvent(t *testing.T, g *Gateway, id, kind string, payload json.RawMessage) {
	t.Helper()
	err := state.Transaction(t.Context(), g.store.DB, func(tx *sql.Tx) error {
		entry := acp.LogEntry{TS: time.Now().UnixMilli(), Kind: kind, Payload: payload}
		if err := tx.QueryRow("UPDATE sessions SET last_seq=last_seq+1 WHERE id=? RETURNING last_seq", id).Scan(&entry.Seq); err != nil {
			return err
		}
		_, err := tx.Exec("INSERT INTO conversation_events(session_id,seq,body) VALUES (?,?,?)", id, entry.Seq, string(network.MustRawJSON(entry)))
		return err
	})
	if err != nil {
		t.Fatal(err)
	}
}

func TestReaperSettlesAChatWhoseWorkerDiedAndResumesItOnce(t *testing.T) {
	home := t.TempDir()
	launched := make(chan session.SessionInfo, 2)
	var g *Gateway
	g, _ = identityGateway(t, home, func(_ context.Context, info session.SessionInfo, _ string) (string, error) {
		launched <- info
		// The resumed agent takes its prompt and dies, like a machine that drops off again.
		appendStoredEvent(t, g, info.ID, "prompt", network.MustRawJSON(map[string]any{"text": map[string]string{"text": gatewaymcp.AutoResumePrompt}}))
		_, err := g.store.DB.Exec(`UPDATE sessions SET ended_at=2,conversation_state='working' WHERE id=?`, info.ID)
		return info.ID, err
	})
	stuckChat(t, g, seedFolder(t, home), "session-dead")
	g.reapStoppedChats(context.Background())
	g.starting.Wait()
	if got := <-launched; got.ID != "session-dead" || got.AgentSessionID != "agent-1" {
		t.Fatalf("resumed %+v", got)
	}
	// Dying again inside the window settles the chat and leaves it for the person.
	g.reapStoppedChats(context.Background())
	g.starting.Wait()
	select {
	case got := <-launched:
		t.Fatalf("resumed twice: %+v", got)
	default:
	}
	stored, err := session.StoredSession(context.Background(), g.store.Reader, "session-dead")
	if err != nil || stored.ConversationState != "idle" || stored.State.Running || len(stored.Subagents) != 0 {
		t.Fatalf("settled row: %+v, %v", stored, err)
	}
	var body string
	if err := g.store.Reader.QueryRow("SELECT group_concat(body) FROM conversation_events WHERE session_id=?", "session-dead").Scan(&body); err != nil || !strings.Contains(body, `"agent_exit"`) || strings.Contains(body, `"notice"`) {
		t.Fatalf("transcript %q, %v", body, err)
	}
	// The window is read from the log: once its auto-resume is old, a cut-off turn resumes again.
	if cut, err := cutOffTurn(t.Context(), g.store.Reader, "session-dead", time.Now()); err != nil || cut {
		t.Fatalf("settled chat cut off = %t, %v", cut, err)
	}
	appendStoredEvent(t, g, "session-dead", "prompt", network.MustRawJSON(map[string]any{"text": map[string]string{"text": "again"}}))
	if cut, err := cutOffTurn(t.Context(), g.store.Reader, "session-dead", time.Now()); err != nil || cut {
		t.Fatalf("resumed again inside the window: %t, %v", cut, err)
	}
	if cut, err := cutOffTurn(t.Context(), g.store.Reader, "session-dead", time.Now().Add(gatewaymcp.AutoResumeWindow)); err != nil || !cut {
		t.Fatalf("not resumed after the window: %t, %v", cut, err)
	}
}

// A worker that cannot save its exit (the database stayed locked) still ends its row as idle; the
// open turn in its log is what shows the chat was cut off, so it resumes like any dead worker.
func TestReaperResumesAChatThatEndedIdleMidTurn(t *testing.T) {
	home := t.TempDir()
	launched := make(chan string, 2)
	g, _ := identityGateway(t, home, func(_ context.Context, info session.SessionInfo, _ string) (string, error) {
		launched <- info.ID
		return info.ID, nil
	})
	dir := seedFolder(t, home)
	for _, id := range []string{"session-cut", "session-done"} {
		info := session.SessionInfo{ID: id, Directory: dir, Harness: "claude", Mode: "default", Transport: "acp", AgentSessionID: "agent-" + id, ConversationState: "working", State: session.TerminalState{Running: true}}
		if err := session.UpsertSession(t.Context(), g.store.DB, info); err != nil {
			t.Fatal(err)
		}
		appendStoredEvent(t, g, id, "prompt", network.MustRawJSON(map[string]any{"text": map[string]string{"text": "go"}}))
		if err := session.EndSession(t.Context(), g.store.DB, id, session.TerminalState{ExitCode: -1}); err != nil {
			t.Fatal(err)
		}
	}
	appendStoredEvent(t, g, "session-done", "turn_end", json.RawMessage(`{"stopReason":"end_turn"}`))
	g.reapStoppedChats(t.Context())
	g.starting.Wait()
	select {
	case got := <-launched:
		if got != "session-cut" {
			t.Fatal("resumed", got)
		}
	default:
		t.Fatal("the cut-off chat did not resume")
	}
	select {
	case got := <-launched:
		t.Fatal("resumed a chat that finished its turn:", got)
	default:
	}
	var notices int
	if err := g.store.Reader.QueryRow("SELECT count(*) FROM conversation_events WHERE session_id='session-done' AND kind='notice'").Scan(&notices); err != nil || notices != 0 {
		t.Fatal("settled chat got a stop notice", notices, err)
	}
}

func TestResumeRestartsAStoppedChatUnderItsOwnID(t *testing.T) {
	home := t.TempDir()
	launched := make(chan session.SessionInfo, 2)
	g, _ := identityGateway(t, home, func(_ context.Context, info session.SessionInfo, _ string) (string, error) {
		launched <- info
		return info.ID, nil
	})
	for _, prompt := range []string{"", "continue"} {
		id := "session-resume"
		if prompt != "" {
			id = "session-prompt"
		}
		stuckChat(t, g, seedFolder(t, home), id)
		if _, err := g.store.DB.Exec("UPDATE sessions SET closed_at=2 WHERE id=?", id); err != nil {
			t.Fatal(err)
		}
		info, err := g.resumeSession(t.Context(), id, prompt, "resume-prompt")
		if err != nil || info.ID != id || !info.ClosedAt.IsZero() || info.ConversationState != "starting" || !info.Reachable {
			t.Fatalf("resume: %+v, %v", info, err)
		}
		g.starting.Wait()
		if got := <-launched; got.ID != id || !got.ClosedAt.IsZero() || got.AgentSessionID != "agent-1" || got.ConversationState != "starting" {
			t.Fatalf("worker launch %+v", got)
		}
		if _, err := g.resumeSession(t.Context(), id, "", ""); !errors.Is(err, errResumeConflict) {
			t.Fatalf("second resume: %v", err)
		}
		stored, err := session.StoredSession(t.Context(), g.store.Reader, id)
		if err != nil || !stored.ClosedAt.IsZero() {
			t.Fatalf("reopened row: %+v, %v", stored, err)
		}
		if prompt != "" {
			seen, err := network.StoredPromptID(t.Context(), g.store, id, "resume-prompt")
			if err != nil || !seen {
				t.Fatalf("prompt was not queued: %v", err)
			}
		}
	}
}

// A killed agent leaves its worker running: the chat reads as stopped and must still resume.
func TestWorkerThatOutlivedItsAgentIsStoppedSoTheChatResumes(t *testing.T) {
	home := t.TempDir()
	launched := make(chan session.SessionInfo, 1)
	g, _ := identityGateway(t, home, func(_ context.Context, info session.SessionInfo, _ string) (string, error) {
		launched <- info
		return info.ID, nil
	})
	const id = "session-zombie"
	stuckChat(t, g, seedFolder(t, home), id)
	if _, err := g.store.DB.Exec("UPDATE sessions SET ended_at=0,subagents='',conversation_state='idle',last_event_at=? WHERE id=?", time.Now().UnixNano(), id); err != nil {
		t.Fatal(err)
	}
	var stops atomic.Int32
	worker := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path == "/state" {
			network.WriteJSON(w, session.TerminalState{ExitCode: -1})
			return
		}
		stops.Add(1)
		if err := session.EndSession(r.Context(), g.store.DB, id, session.TerminalState{}); err != nil {
			t.Error(err)
		}
		w.WriteHeader(http.StatusNoContent)
	}))
	defer worker.Close()
	dir := filepath.Join(home, "network", "sessions", id)
	if err := os.MkdirAll(dir, 0700); err != nil {
		t.Fatal(err)
	}
	if err := network.PublishWorkerEndpoint(dir, network.WorkerRecord{ID: id, PID: os.Getpid(), Address: strings.TrimPrefix(worker.URL, "http://"), Secret: strings.Repeat("s", 64)}); err != nil {
		t.Fatal(err)
	}
	// Just quiet is not enough for the reaper: the worker may be replacing its agent.
	g.reapStoppedChats(t.Context())
	if stops.Load() != 0 {
		t.Fatal("reaper stopped a chat that just had activity")
	}
	if info, err := g.resumeSession(t.Context(), id, "", ""); err != nil || info.ConversationState != "starting" {
		t.Fatalf("resume: %+v, %v", info, err)
	}
	g.starting.Wait()
	if got := <-launched; got.ID != id || stops.Load() != 1 {
		t.Fatalf("launched %+v after %d stops", got, stops.Load())
	}
}

func TestMessageToAStoppedChatResumesItAndQueuesTheMessage(t *testing.T) {
	home := t.TempDir()
	launched := make(chan session.SessionInfo, 2)
	g, _ := identityGateway(t, home, func(_ context.Context, info session.SessionInfo, _ string) (string, error) {
		launched <- info
		return info.ID, nil
	})
	stuckChat(t, g, seedFolder(t, home), "session-stopped")
	owner := session.BrowserActor(testBrowserEmail)
	if _, err := g.store.DB.Exec("UPDATE sessions SET started_by=? WHERE id='session-stopped'", string(network.MustRawJSON(owner))); err != nil {
		t.Fatal(err)
	}
	choice := httptest.NewRequest(http.MethodPost, "/api/sessions/session-stopped/conversation/config", strings.NewReader(`{"key":"model","value":"gemini"}`))
	choice = choice.WithContext(session.WithActor(choice.Context(), owner))
	choice.SetPathValue("id", "session-stopped")
	reply := httptest.NewRecorder()
	g.serveWantedConfig(reply, choice)
	var model string
	if err := g.store.Reader.QueryRow("SELECT json_extract(wanted_config,'$.model') FROM sessions WHERE id='session-stopped'").Scan(&model); reply.Code != http.StatusOK || err != nil || model != "gemini" || len(launched) != 0 {
		t.Fatalf("stopped chat config: %d %q %v, %d launches", reply.Code, model, err, len(launched))
	}
	send := func() int {
		r := httptest.NewRequest(http.MethodPost, "/api/sessions/session-stopped/conversation/prompt", strings.NewReader(`{"text":"continue"}`))
		r = r.WithContext(session.WithActor(r.Context(), owner))
		r.SetPathValue("id", "session-stopped")
		r.Header.Set("Idempotency-Key", "stopped-prompt-1")
		w := httptest.NewRecorder()
		g.ServePrompt(w, r)
		return w.Code
	}
	if code := send(); code != http.StatusOK && code != http.StatusAccepted {
		t.Fatalf("prompt to a stopped chat: %d", code)
	}
	g.starting.Wait()
	if got := <-launched; got.ID != "session-stopped" || got.AgentSessionID != "agent-1" {
		t.Fatalf("worker launch %+v", got)
	}
	if seen, err := network.StoredPromptID(t.Context(), g.store, "session-stopped", "stopped-prompt-1"); err != nil || !seen {
		t.Fatalf("message not queued: %t, %v", seen, err)
	}
	// The retry of the same message is accepted once more and starts nothing.
	if _, err := g.store.DB.Exec("UPDATE sessions SET ended_at=5 WHERE id='session-stopped'"); err != nil {
		t.Fatal(err)
	}
	if code := send(); code != http.StatusOK && code != http.StatusAccepted {
		t.Fatalf("retry: %d", code)
	}
	select {
	case got := <-launched:
		t.Fatalf("retry started the chat again: %+v", got)
	default:
	}
}

func TestPromptReportsWorkerRecordReadFailure(t *testing.T) {
	home := t.TempDir()
	launched := make(chan session.SessionInfo, 1)
	g, _ := identityGateway(t, home, func(_ context.Context, info session.SessionInfo, _ string) (string, error) {
		launched <- info
		return info.ID, nil
	})
	const id = "session-unreadable-worker"
	stuckChat(t, g, seedFolder(t, home), id)
	owner := session.BrowserActor(testBrowserEmail)
	if _, err := g.store.DB.Exec("UPDATE sessions SET started_by=? WHERE id=?", string(network.MustRawJSON(owner)), id); err != nil {
		t.Fatal(err)
	}
	endpoint := filepath.Join(home, "network", "sessions", id, "worker.json")
	if err := os.MkdirAll(endpoint, 0700); err != nil {
		t.Fatal(err)
	}
	send := func() (*httptest.ResponseRecorder, *obs.Event) {
		r := httptest.NewRequest(http.MethodPost, "/api/sessions/"+id+"/conversation/prompt", strings.NewReader(`{"text":"continue"}`))
		ctx, event := obs.Start(session.WithActor(r.Context(), owner), "http", "prompt")
		defer event.End()
		r = r.WithContext(ctx)
		r.SetPathValue("id", id)
		r.Header.Set("Idempotency-Key", "retry-unreadable-worker")
		w := httptest.NewRecorder()
		g.ServePrompt(w, r)
		return w, event
	}
	w, event := send()
	if w.Code != http.StatusServiceUnavailable || strings.TrimSpace(w.Body.String()) != "could not read the chat's worker record" {
		t.Fatalf("unreadable endpoint: %d %q", w.Code, w.Body.String())
	}
	if event.Level != "error" || !strings.Contains(string(network.MustRawJSON(event.Attrs)), "worker.json") {
		t.Fatalf("missing underlying worker read error in diagnostics: %+v", event.Attrs)
	}
	if seen, err := network.StoredPromptID(t.Context(), g.store, id, "retry-unreadable-worker"); err != nil || seen || len(launched) != 0 {
		t.Fatalf("failed request queued or launched: seen=%v err=%v launches=%d", seen, err, len(launched))
	}
	if err := os.Remove(endpoint); err != nil {
		t.Fatal(err)
	}
	if w, _ := send(); w.Code != http.StatusOK {
		t.Fatalf("retry after clearing fixture: %d %q", w.Code, w.Body.String())
	}
	g.starting.Wait()
	if seen, err := network.StoredPromptID(t.Context(), g.store, id, "retry-unreadable-worker"); err != nil || !seen || len(launched) != 1 {
		t.Fatalf("retry failed to queue or launch: seen=%v err=%v launches=%d", seen, err, len(launched))
	}
}

func TestPromptReportsInaccessibleWorkspace(t *testing.T) {
	home := t.TempDir()
	if err := os.Symlink("loop", filepath.Join(home, "loop")); err != nil {
		t.Skipf("symlink unavailable: %v", err)
	}
	g, _ := identityGateway(t, home, nil)
	const id = "session-inaccessible-workspace"
	stuckChat(t, g, seedFolder(t, home), id)
	owner := session.BrowserActor(testBrowserEmail)
	if _, err := g.store.DB.Exec("UPDATE sessions SET directory=?, started_by=? WHERE id=?", filepath.Join(home, "loop"), string(network.MustRawJSON(owner)), id); err != nil {
		t.Fatal(err)
	}
	r := httptest.NewRequest(http.MethodPost, "/api/sessions/"+id+"/conversation/prompt", strings.NewReader(`{"text":"continue"}`))
	ctx, event := obs.Start(session.WithActor(r.Context(), owner), "http", "prompt")
	defer event.End()
	r = r.WithContext(ctx)
	r.SetPathValue("id", id)
	w := httptest.NewRecorder()
	g.ServePrompt(w, r)
	if w.Code != http.StatusServiceUnavailable || strings.TrimSpace(w.Body.String()) != "could not resume the chat to queue the prompt" {
		t.Fatalf("inaccessible workspace: %d %q", w.Code, w.Body.String())
	}
	if event.Level != "error" || !strings.Contains(string(network.MustRawJSON(event.Attrs)), "stat chat workspace") {
		t.Fatalf("missing underlying workspace error in diagnostics: %+v", event.Attrs)
	}
}

func TestSwitchHarnessContinuesTheChatWithAFreshAgent(t *testing.T) {
	home := t.TempDir()
	launched := make(chan session.SessionInfo, 1)
	g, _ := identityGateway(t, home, func(_ context.Context, info session.SessionInfo, _ string) (string, error) {
		launched <- info
		return info.ID, nil
	})
	stuckChat(t, g, seedFolder(t, home), "session-dead")
	info, err := g.switchHarness(context.Background(), "session-dead", "codex")
	if err != nil || info.ID != "session-dead" || info.Harness != "codex" || info.AgentSessionID != "" {
		t.Fatalf("switch: %+v, %v", info, err)
	}
	g.starting.Wait()
	if got := <-launched; got.Harness != "codex" || got.AgentSessionID != "" {
		t.Fatalf("worker launch %+v", got)
	}
}

func TestResumedWorkerReclaimsItsDirectoryOnlyWhenNoWorkerOwnsIt(t *testing.T) {
	root := t.TempDir()
	if err := os.Mkdir(filepath.Join(root, "session-old"), 0o700); err != nil {
		t.Fatal(err)
	}
	if _, err := network.CreateSessionDirectory(root, "session-old", false); !errors.Is(err, os.ErrExist) {
		t.Fatalf("a fresh terminal must not reuse a directory: %v", err)
	}
	if _, err := network.CreateSessionDirectory(root, "session-old", true); err != nil {
		t.Fatalf("reclaim: %v", err)
	}
	if err := os.WriteFile(filepath.Join(root, "session-old", "worker.json"), nil, 0o600); err != nil {
		t.Fatal(err)
	}
	if _, err := network.CreateSessionDirectory(root, "session-old", true); err == nil {
		t.Fatal("reclaimed a directory a worker owns")
	}
}

func TestClientTerminalStartKeepsItsClaimAfterDisconnect(t *testing.T) {
	home := t.TempDir()
	dir := seedFolder(t, home)
	var g *Gateway
	var calls atomic.Int32
	launched := make(chan session.SessionInfo, 1)
	ready := make(chan struct{})
	release := sync.OnceFunc(func() { close(ready) })
	defer release()
	g, origin := identityGateway(t, home, func(ctx context.Context, info session.SessionInfo, _ string) (string, error) {
		if calls.Add(1) != 1 {
			return "", errors.New("terminal launched twice")
		}
		launched <- info
		select {
		case <-ready:
		case <-ctx.Done():
			return "", ctx.Err()
		}
		info.State = session.TerminalState{Interactive: true, Running: true, ExitCode: -1}
		return info.ID, session.UpsertSession(ctx, g.store.DB, info)
	})
	testBrowserSession(t, g.auth, testBrowserEmail, "terminal-owner")
	testBrowserSession(t, g.auth, "member@example.com", "terminal-member")
	input := chatStartRequest{ID: "session-c869f1e8ca0449a5b2ee5a43fd3c1de3", Directory: dir, Harness: "claude", Mode: "default", Transport: "terminal"}
	handler := g.Handler()
	request := func(ctx context.Context, method, path, cookie string, options chatStartRequest) *httptest.ResponseRecorder {
		r := httptest.NewRequestWithContext(ctx, method, origin.String()+path, bytes.NewReader(network.MustRawJSON(options)))
		r.RemoteAddr = "127.0.0.1:8000"
		r.Header.Set("Origin", origin.String())
		r.AddCookie(&http.Cookie{Name: "agentpack_session", Value: cookie})
		w := httptest.NewRecorder()
		handler.ServeHTTP(w, r)
		return w
	}
	ctx, cancel := context.WithCancel(t.Context())
	defer cancel()
	first := make(chan *httptest.ResponseRecorder, 1)
	go func() { first <- request(ctx, http.MethodPost, "/api/sessions", "terminal-owner", input) }()
	select {
	case info := <-launched:
		if info.ID != input.ID || info.Transport != "terminal" {
			t.Fatalf("worker launch %+v", info)
		}
	case result := <-first:
		t.Fatalf("claim answered before launching: %d %s", result.Code, result.Body)
	case <-time.After(3 * time.Second):
		t.Fatal("terminal did not start")
	}
	cancel()
	if w := request(t.Context(), http.MethodPost, "/api/sessions", "terminal-owner", input); w.Code != http.StatusServiceUnavailable {
		t.Fatalf("unfinished replay: %d %s", w.Code, w.Body)
	}
	if w := request(t.Context(), http.MethodPost, "/api/sessions", "terminal-member", input); w.Code != http.StatusConflict {
		t.Fatalf("claim by another actor: %d %s", w.Code, w.Body)
	}
	different := input
	different.Mode = "different"
	if w := request(t.Context(), http.MethodPost, "/api/sessions", "terminal-owner", different); w.Code != http.StatusConflict {
		t.Fatalf("claim with different input: %d %s", w.Code, w.Body)
	}
	different = input
	different.Transport = "acp"
	if w := request(t.Context(), http.MethodPost, "/api/sessions", "terminal-owner", different); w.Code != http.StatusConflict {
		t.Fatalf("claim from a different transport: %d %s", w.Code, w.Body)
	}
	release()
	select {
	case result := <-first:
		if result.Code != http.StatusOK {
			t.Fatalf("disconnected claim: %d %s", result.Code, result.Body)
		}
	case <-time.After(3 * time.Second):
		t.Fatal("terminal claim did not finish")
	}
	for _, w := range []*httptest.ResponseRecorder{
		request(t.Context(), http.MethodPost, "/api/sessions", "terminal-owner", input),
		request(t.Context(), http.MethodGet, "/api/sessions/"+input.ID, "terminal-owner", chatStartRequest{}),
	} {
		var info session.SessionInfo
		if err := json.Unmarshal(w.Body.Bytes(), &info); w.Code != http.StatusOK || err != nil || info.ID != input.ID || !info.State.Interactive {
			t.Fatalf("recover terminal: %d %s", w.Code, w.Body)
		}
	}
	if calls.Load() != 1 {
		t.Fatalf("terminal launched %d times", calls.Load())
	}
}

// A chat whose agent was not signed in records a sign-in notice, and after the sign-in it starts
// fresh under its own ID even though the agent never made a session.
func TestSignInFailureMarksTheNoticeAndTheChatStartsLater(t *testing.T) {
	home := t.TempDir()
	dir := seedFolder(t, home)
	launches := 0
	launched := make(chan session.SessionInfo, 1)
	g, _ := identityGateway(t, home, func(_ context.Context, info session.SessionInfo, _ string) (string, error) {
		if launches++; launches == 1 {
			return "", errors.New("Antigravity" + network.NotSignedIn + "gigacomp.")
		}
		launched <- info
		return info.ID, nil
	})
	info, err := g.startSession(context.Background(), session.LocalActor("local"), session.SessionInfo{Directory: dir, Harness: "agy", Mode: "default", Transport: "acp"}, "")
	if err != nil {
		t.Fatal(err)
	}
	g.starting.Wait()
	var body string
	if err := g.store.Reader.QueryRow("SELECT group_concat(body) FROM conversation_events WHERE session_id=?", info.ID).Scan(&body); err != nil || !strings.Contains(body, `"code":"auth_required"`) || !strings.Contains(body, `"harness":"agy"`) || !strings.Contains(body, `"id":"google"`) {
		t.Fatalf("transcript %q, %v", body, err)
	}
	if _, err := g.resumeSession(context.Background(), info.ID, "hello", "resume-prompt-0001"); err != nil {
		t.Fatalf("resume after sign-in: %v", err)
	}
	if _, err := g.resumeSession(context.Background(), info.ID, "hello", "resume-prompt-0001"); err != nil {
		t.Fatalf("retry resume after sign-in: %v", err)
	}
	g.starting.Wait()
	if got := <-launched; got.ID != info.ID || got.AgentSessionID != "" {
		t.Fatalf("worker launch %+v", got)
	}
}

// A worker last-line that is only the end of Codex's revoked-token JSON still becomes a sign-in card.
func TestRevokedTokenLastLineMarksAuthRequired(t *testing.T) {
	home := t.TempDir()
	dir := seedFolder(t, home)
	g, _ := identityGateway(t, home, func(context.Context, session.SessionInfo, string) (string, error) {
		return "", errors.New(`your refresh token was revoked. Please log out and sign in again.\n\nYou have been logged out. Please try again."}.`)
	})
	info, err := g.startSession(context.Background(), session.LocalActor("local"), session.SessionInfo{Directory: dir, Harness: "codex", Mode: "default", Transport: "acp"}, "")
	if err != nil {
		t.Fatal(err)
	}
	g.starting.Wait()
	var body string
	if err := g.store.Reader.QueryRow("SELECT group_concat(body) FROM conversation_events WHERE session_id=?", info.ID).Scan(&body); err != nil || !strings.Contains(body, `"code":"auth_required"`) || !strings.Contains(body, `"harness":"codex"`) {
		t.Fatalf("transcript %q, %v", body, err)
	}
}

func TestStartingChatPersistsThreePromptsBeforeTheWorkerExists(t *testing.T) {
	home := t.TempDir()
	dir := seedFolder(t, home)
	release := make(chan struct{})
	g, origin := identityGateway(t, home, func(_ context.Context, info session.SessionInfo, _ string) (string, error) {
		<-release
		return info.ID, nil
	})
	defer close(release)
	actor := session.BrowserActor(testBrowserEmail)
	input := chatStartRequest{ID: "session-d7148a740d2c495991c792576427836d", Directory: dir,
		Harness: "claude", Mode: "default", Transport: "acp", FirstMessage: "one"}
	if _, err := g.claimChatStart(t.Context(), actor, input); err != nil {
		t.Fatal(err)
	}
	submit := func(text, key string) {
		r := httptest.NewRequest(http.MethodPost, origin.String()+"/api/sessions/"+input.ID+"/conversation/prompt", strings.NewReader(string(network.MustRawJSON(map[string]string{"text": text}))))
		r.Header.Set("Authorization", "Bearer "+g.local.Secret)
		r.Header.Set("Idempotency-Key", key)
		r = r.WithContext(session.WithActor(r.Context(), actor))
		w := httptest.NewRecorder()
		g.Handler().ServeHTTP(w, r)
		var result struct {
			Queued string `json:"queued"`
		}
		if err := json.Unmarshal(w.Body.Bytes(), &result); err != nil || w.Code != http.StatusOK || result.Queued != key {
			t.Fatalf("queue response = %d %s", w.Code, w.Body.String())
		}
	}
	submit("two", "request-000000002")
	submit("three", "request-000000003")
	submit("two", "request-000000002")
	var title string
	if err := g.store.Reader.QueryRowContext(t.Context(), "SELECT title FROM sessions WHERE id=?", input.ID).Scan(&title); err != nil || title != "one" {
		t.Fatalf("title = %q, err = %v", title, err)
	}
	entries, seq, _, err := network.StoredConversationTail(t.Context(), g.store.Reader, input.ID, 0)
	if err != nil || seq != 3 || len(entries) != 3 {
		t.Fatalf("persisted queue = %+v seq=%d err=%v", entries, seq, err)
	}
	for i, want := range []string{"one", "two", "three"} {
		body, err := network.PromptInputFromLog(entries[i].Payload)
		if entries[i].Kind != "queued_prompt" || err != nil || body.Text != want || body.QueueID == "" {
			t.Fatalf("persisted prompt %d = %s %s, want %q with a queue ID", i, entries[i].Kind, entries[i].Payload, want)
		}
	}
}

func TestStartingChatAcceptsImagesBeforeWorkerExists(t *testing.T) {
	home := t.TempDir()
	dir := seedFolder(t, home)
	release := make(chan struct{})
	g, origin := identityGateway(t, home, func(_ context.Context, info session.SessionInfo, _ string) (string, error) {
		<-release
		return info.ID, nil
	})
	defer close(release)
	actor := session.BrowserActor(testBrowserEmail)
	input := chatStartRequest{ID: "session-d7148a740d2c495991c792576427836d", Directory: dir,
		Harness: "claude", Mode: "default", Transport: "acp"}
	if _, err := g.claimChatStart(t.Context(), actor, input); err != nil {
		t.Fatal(err)
	}
	post := func(suffix string, data []byte) *httptest.ResponseRecorder {
		t.Helper()
		r := httptest.NewRequest(http.MethodPost, origin.String()+"/api/sessions/"+input.ID+"/conversation/"+suffix, bytes.NewReader(data))
		r.Header.Set("Authorization", "Bearer "+g.local.Secret)
		r = r.WithContext(session.WithActor(r.Context(), actor))
		w := httptest.NewRecorder()
		g.Handler().ServeHTTP(w, r)
		if w.Code != http.StatusOK {
			t.Fatalf("%s: %d %s", suffix, w.Code, w.Body.String())
		}
		return w
	}
	png := []byte{0x89, 'P', 'N', 'G', 13, 10, 26, 10}
	var result struct {
		SHA string `json:"sha"`
	}
	if err := json.Unmarshal(post("blobs", png).Body.Bytes(), &result); err != nil {
		t.Fatal(err)
	}
	sessionDir, err := sessionBlobDir(home, input.ID)
	if err != nil {
		t.Fatal(err)
	}
	if data, err := network.ReadSessionBlob(sessionDir, result.SHA); err != nil || !bytes.Equal(data, png) {
		t.Fatalf("worker blob store: %x %v", data, err)
	}
	post("prompt/images", network.MustRawJSON(map[string]any{
		"images": []map[string]string{{"sha": result.SHA, "name": "screen.png"}},
	}))
	entries, _, _, err := network.StoredConversationTail(t.Context(), g.store.Reader, input.ID, 0)
	if err != nil || len(entries) != 1 || entries[0].Kind != "queued_prompt" {
		t.Fatalf("queued image prompt: %+v %v", entries, err)
	}
	prompt, err := network.PromptInputFromLog(entries[0].Payload)
	if err != nil || len(prompt.Images) != 1 || prompt.Images[0].Sha != result.SHA {
		t.Fatalf("queued image: %+v %v", prompt.Images, err)
	}
}

func TestSessionStartFirstImages(t *testing.T) {
	home := t.TempDir()
	dir := seedFolder(t, home)
	release := make(chan struct{})
	g, origin := identityGateway(t, home, func(_ context.Context, info session.SessionInfo, _ string) (string, error) {
		<-release
		return info.ID, nil
	})
	defer g.starting.Wait()
	defer close(release)
	actor := session.BrowserActor(testBrowserEmail)
	png := func(fill byte, size int) []byte {
		return append([]byte{0x89, 'P', 'N', 'G', 13, 10, 26, 10}, bytes.Repeat([]byte{fill}, size)...)
	}
	// The first image alone is past the 1 MiB that other routes read.
	big, small := png(1, 1<<20), png(2, 1)
	two := []network.FirstPromptImage{{Name: "dir/a.png", Width: 3, Height: 4, Data: big}, {Name: "b.png", Data: small}}
	start := func(id, transport, message string, images []network.FirstPromptImage) *httptest.ResponseRecorder {
		t.Helper()
		body := network.MustRawJSON(chatStartRequest{ID: id, Directory: dir, Harness: "claude", Mode: "default",
			Transport: transport, FirstMessage: message, FirstImages: images})
		r := httptest.NewRequest(http.MethodPost, origin.String()+"/api/sessions", bytes.NewReader(body))
		r.Header.Set("Authorization", "Bearer "+g.local.Secret)
		r = r.WithContext(session.WithActor(r.Context(), actor))
		w := httptest.NewRecorder()
		g.Handler().ServeHTTP(w, r)
		return w
	}
	queued := func(id string) []acp.PromptInput {
		t.Helper()
		entries, _, _, err := network.StoredConversationTail(t.Context(), g.store.Reader, id, 0)
		if err != nil {
			t.Fatal(err)
		}
		var prompts []acp.PromptInput
		for _, entry := range entries {
			if entry.Kind != "queued_prompt" {
				continue
			}
			prompt, err := network.PromptInputFromLog(entry.Payload)
			if err != nil {
				t.Fatal(err)
			}
			prompts = append(prompts, prompt)
		}
		return prompts
	}
	stored := func(id string, data []byte) bool {
		t.Helper()
		sessionDir, err := sessionBlobDir(home, id)
		if err != nil {
			t.Fatal(err)
		}
		sum := sha256.Sum256(data)
		got, err := network.ReadSessionBlob(sessionDir, hex.EncodeToString(sum[:]))
		return err == nil && bytes.Equal(got, data)
	}

	const withText = "session-11111111111111111111111111111111"
	for range 2 { // the replay answers with the same row and queues nothing more
		w := start(withText, "acp", "look", two)
		var info session.SessionInfo
		if err := json.Unmarshal(w.Body.Bytes(), &info); w.Code != http.StatusOK || err != nil || info.ID != withText {
			t.Fatalf("start = %d %s", w.Code, w.Body.String())
		}
	}
	prompts := queued(withText)
	if len(prompts) != 1 || prompts[0].Text != "look" || len(prompts[0].Images) != 2 {
		t.Fatalf("queued prompts = %+v", prompts)
	}
	if first := prompts[0].Images[0]; first.Name != "a.png" || first.Width != 3 || first.Height != 4 {
		t.Fatalf("first image = %+v", first)
	}
	if !stored(withText, big) || !stored(withText, small) {
		t.Fatal("images are not in the session's blob store")
	}

	two[1] = network.FirstPromptImage{Name: "report.pdf", Data: []byte("%PDF-1.7\n")}
	const imagesOnly = "session-22222222222222222222222222222222"
	if w := start(imagesOnly, "acp", "", two[1:]); w.Code != http.StatusOK {
		t.Fatalf("images only = %d %s", w.Code, w.Body.String())
	}
	if prompts := queued(imagesOnly); len(prompts) != 1 || prompts[0].Text != "" || len(prompts[0].Images) != 1 || prompts[0].Images[0].Name != "report.pdf" {
		t.Fatalf("images-only prompt = %+v", prompts)
	}

	// A taken ID is refused before any byte is written.
	other := png(3, 1)
	if w := start(withText, "acp", "look", []network.FirstPromptImage{{Data: other}}); w.Code != http.StatusConflict || stored(withText, other) {
		t.Fatalf("taken ID = %d %s", w.Code, w.Body.String())
	}

	const refused = "session-33333333333333333333333333333333"
	for name, tc := range map[string]struct {
		transport string
		images    []network.FirstPromptImage
	}{
		"terminal":    {"terminal", two[1:]},
		"empty file":  {"acp", []network.FirstPromptImage{{}}},
		"negative":    {"acp", []network.FirstPromptImage{{Width: -1, Data: small}}},
		"33 images":   {"acp", slices.Repeat(two[1:], network.MaxPromptImages+1)},
		"over 20 MiB": {"acp", []network.FirstPromptImage{{Data: png(4, network.MaxBlobBytes)}}},
	} {
		// "invalid request" would read as an older gateway in the web UI.
		if w := start(refused, tc.transport, "look", tc.images); w.Code != http.StatusBadRequest || strings.Contains(w.Body.String(), "invalid request") {
			t.Fatalf("%s = %d %s", name, w.Code, w.Body.String())
		}
	}
	if _, err := session.StoredSession(t.Context(), g.store.Reader, refused); !errors.Is(err, session.ErrSessionNotFound) {
		t.Fatalf("refused start left a row: %v", err)
	}

	const unwritable = "session-44444444444444444444444444444444"
	sessionDir := filepath.Join(home, "network", "sessions", unwritable)
	if err := os.MkdirAll(sessionDir, 0o700); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(sessionDir, "blobs"), nil, 0o600); err != nil {
		t.Fatal(err)
	}
	if w := start(unwritable, "acp", "look", two[1:]); w.Code != http.StatusOK {
		t.Fatalf("unwritable blobs = %d %s", w.Code, w.Body.String())
	}
	if info, err := session.StoredSession(t.Context(), g.store.Reader, unwritable); err != nil || info.EndedAt.IsZero() {
		t.Fatalf("failed blob write did not fail the start: %+v %v", info, err)
	}
}

func TestStopRetryDoesNotStopReplacementWorker(t *testing.T) {
	home := t.TempDir()
	g, _ := identityGateway(t, home, nil)
	var stops atomic.Int32
	worker := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Method != http.MethodPost || r.URL.Path != "/stop" {
			t.Errorf("unexpected worker request %s %s", r.Method, r.URL.Path)
		}
		stops.Add(1)
		w.WriteHeader(http.StatusOK)
	}))
	defer worker.Close()
	const id = "session-stop"
	const requestID = "stop-intent-0001"
	directory := filepath.Join(home, "network", "sessions", id)
	if err := os.MkdirAll(directory, 0700); err != nil {
		t.Fatal(err)
	}
	record := network.WorkerRecord{ID: id, Address: strings.TrimPrefix(worker.URL, "http://")}
	writeWorker := func(secret string) {
		t.Helper()
		record.Secret = strings.Repeat(secret, 64)
		if err := network.PublishWorkerEndpoint(directory, record); err != nil {
			t.Fatal(err)
		}
	}
	writeWorker("a")
	if err := g.stopSession(t.Context(), id, requestID); err != nil {
		t.Fatal(err)
	}
	writeWorker("b")
	if err := g.stopSession(t.Context(), id, requestID); err != nil || stops.Load() != 1 {
		t.Fatalf("stop retry sent to replacement: stops=%d err=%v", stops.Load(), err)
	}
	if err := g.stopSession(t.Context(), id, "stop-intent-0002"); err != nil || stops.Load() != 2 {
		t.Fatalf("new request did not stop replacement: stops=%d err=%v", stops.Load(), err)
	}
}

func TestReaperSettlesInterruptedChatStart(t *testing.T) {
	g, _ := identityGateway(t, t.TempDir(), nil)
	ctx := t.Context()
	old := time.Now().Add(-3 * time.Minute)
	for _, id := range []string{"session-orphan", "session-in-flight"} {
		if err := session.UpsertSession(ctx, g.store.DB, session.SessionInfo{ID: id, Harness: "codex", Transport: "acp", ConversationState: "starting", StartedAt: old, LastUsed: old}); err != nil {
			t.Fatal(err)
		}
	}
	g.startingChats.Store("session-in-flight", struct{}{})
	g.reapStoppedChats(ctx)
	orphan, err := session.StoredSession(ctx, g.store.Reader, "session-orphan")
	if err != nil || orphan.EndedAt.IsZero() {
		t.Fatalf("interrupted start stayed active: %v", err)
	}
	active, err := session.StoredSession(ctx, g.store.Reader, "session-in-flight")
	if err != nil || !active.EndedAt.IsZero() {
		t.Fatalf("reaper settled an active start: %v", err)
	}
}

func TestCloseRunningSessionStopsWorkerAndStaysClosedWhenItEnds(t *testing.T) {
	t.Run("local", func(t *testing.T) { testCloseRunningSessionStopsWorker(t, false) })
	t.Run("replicated", func(t *testing.T) { testCloseRunningSessionStopsWorker(t, true) })
}

func testCloseRunningSessionStopsWorker(t *testing.T, closeOnPeer bool) {
	home := t.TempDir()
	g, origin := identityGateway(t, home, nil)
	ctx := t.Context()
	const id = "session-running-close"
	actor, err := g.localActor(ctx)
	if err != nil {
		t.Fatal(err)
	}
	info := session.SessionInfo{
		ID: id, Directory: seedFolder(t, home), Harness: "claude", Transport: "acp",
		ConversationState: "working", State: session.TerminalState{Running: true}, StartedBy: &actor,
	}
	if err := session.UpsertSession(ctx, g.store.DB, info); err != nil {
		t.Fatal(err)
	}
	var stops atomic.Int32
	worker := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Method == http.MethodGet && r.URL.Path == "/state" {
			network.WriteJSON(w, info.State)
			return
		}
		if r.Method != http.MethodPost || r.URL.Path != "/stop" {
			t.Errorf("unexpected worker request %s %s", r.Method, r.URL.Path)
		}
		stops.Add(1)
		w.WriteHeader(http.StatusOK)
	}))
	defer worker.Close()
	directory := filepath.Join(home, "network", "sessions", id)
	if err := os.MkdirAll(directory, 0o700); err != nil {
		t.Fatal(err)
	}
	if err := network.PublishWorkerEndpoint(directory, network.WorkerRecord{
		ID: id, Address: strings.TrimPrefix(worker.URL, "http://"), Secret: strings.Repeat("c", 64),
	}); err != nil {
		t.Fatal(err)
	}

	if closeOnPeer {
		// A shared closed_at write reaches the owning gateway without going through its HTTP handler.
		if _, err := g.store.DB.Exec("UPDATE sessions SET closed_at=? WHERE id=?", time.Now().UnixNano(), id); err != nil {
			t.Fatal(err)
		}
		g.reapStoppedChats(ctx)
	} else {
		req := httptest.NewRequest(http.MethodPatch, origin.String()+"/api/sessions/"+id, strings.NewReader(`{"closed":true}`))
		req.Header.Set("Authorization", "Bearer "+g.local.Secret)
		w := httptest.NewRecorder()
		g.Handler().ServeHTTP(w, req)
		if w.Code != http.StatusOK {
			t.Fatalf("close running session: %d %s", w.Code, w.Body)
		}
	}
	g.operations.Wait()
	if stops.Load() != 1 {
		t.Fatalf("worker stop count = %d, want 1", stops.Load())
	}
	stored, err := session.StoredSession(ctx, g.store.Reader, id)
	if err != nil || stored.ClosedAt.IsZero() {
		t.Fatalf("expected closed_at set: %+v %v", stored, err)
	}
	closedAt := stored.ClosedAt

	// A late live-session upsert and the worker's subsequent EndSession must keep it closed.
	if err := session.UpsertSession(ctx, g.store.DB, info); err != nil {
		t.Fatal(err)
	}
	if err := session.EndSession(ctx, g.store.DB, id, session.TerminalState{ExitCode: 0}); err != nil {
		t.Fatal(err)
	}
	after, err := session.StoredSession(ctx, g.store.Reader, id)
	if err != nil || after.EndedAt.IsZero() || !after.ClosedAt.Equal(closedAt) {
		t.Fatalf("closed session changed on end: ended=%v closed=%v want=%v err=%v", after.EndedAt, after.ClosedAt, closedAt, err)
	}
}

func TestStopOrCloseCancelsChatStillStarting(t *testing.T) {
	t.Run("stop", func(t *testing.T) { testStopChatStillStarting(t, false) })
	t.Run("close", func(t *testing.T) { testStopChatStillStarting(t, true) })
}

func testStopChatStillStarting(t *testing.T, closeChat bool) {
	g, origin := identityGateway(t, t.TempDir(), nil)
	ctx := t.Context()
	actor, err := g.localActor(ctx)
	if err != nil {
		t.Fatal(err)
	}
	info := session.SessionInfo{ID: "session-starting-stop", Harness: "claude", Transport: "acp", ConversationState: "starting", StartedAt: time.Now(), LastUsed: time.Now(), StartedBy: &actor}
	if err := session.UpsertSession(ctx, g.store.DB, info); err != nil {
		t.Fatal(err)
	}
	launched := make(chan struct{})
	g.options.Start = func(ctx context.Context, _ session.SessionInfo, _ string) (string, error) {
		close(launched)
		<-ctx.Done()
		return "", ctx.Err()
	}
	g.startInBackground(ctx, info, "", nil)
	<-launched
	if closeChat {
		req := httptest.NewRequest(http.MethodPatch, origin.String()+"/api/sessions/"+info.ID, strings.NewReader(`{"closed":true}`))
		req.Header.Set("Authorization", "Bearer "+g.local.Secret)
		w := httptest.NewRecorder()
		g.Handler().ServeHTTP(w, req)
		if w.Code != http.StatusOK {
			t.Fatalf("close starting chat: %d %s", w.Code, w.Body)
		}
		g.operations.Wait()
	} else if _, err := g.stopAndWait(ctx, info); err != nil {
		t.Fatal(err)
	}
	g.starting.Wait()
	stopped, err := session.StoredSession(ctx, g.store.Reader, info.ID)
	if err != nil || stopped.EndedAt.IsZero() {
		t.Fatalf("starting chat did not stop: ended=%v err=%v", stopped.EndedAt, err)
	}
	var notices int
	if err := g.store.Reader.QueryRowContext(ctx, "SELECT count(*) FROM conversation_events WHERE session_id=? AND kind='notice'", info.ID).Scan(&notices); err != nil || notices != 0 {
		t.Fatalf("deliberate stop recorded %d failure notices (err %v)", notices, err)
	}
}
