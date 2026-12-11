package gateway

import (
	"context"
	"encoding/json"
	"errors"
	"io"
	"net/http"
	"net/http/httptest"
	"net/url"
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"sync/atomic"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/gateway/crew"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state"
)

func TestCrewBuildMetadataRequiresItsAccountIncarnation(t *testing.T) {
	home := t.TempDir()
	dir := seedFolder(t, home)
	g, origin := identityGateway(t, home, nil)
	t.Setenv("AGENTPACK_TEST_ACP", "3")
	owner := session.Actor{Kind: "mcp", Account: true, User: testBrowserEmail, Incarnation: "original"}
	folder, err := network.FolderIdentity(dir)
	if err != nil {
		t.Fatal(err)
	}
	build := session.SessionInfo{ID: "session-private", Name: "Private build", Title: "Private title",
		Directory: dir, FolderID: folder, Harness: "claude", Transport: "acp", AgentSessionID: "prior-1",
		CrewLink: &session.CrewLink{ThreadID: "thread", AgentID: "agent"}, StartedBy: &owner, StartedAt: time.Unix(1, 0)}
	if err := session.UpsertSession(t.Context(), g.store.DB, build); err != nil {
		t.Fatal(err)
	}
	if _, err := g.store.DB.Exec("UPDATE sessions SET turns=1,last_event_at=? WHERE id=?", build.StartedAt.UnixNano(), build.ID); err != nil {
		t.Fatal(err)
	}
	for _, endpoint := range []struct{ path, id string }{
		{"/api/usage?from=0&to=3600", build.ID},
		{"/api/agent-sessions?directory=" + url.QueryEscape(dir) + "&harness=claude&explicit=1", build.AgentSessionID},
		{"/api/recent", build.AgentSessionID},
	} {
		for _, incarnation := range []string{"recreated", owner.Incarnation, "recreated"} {
			actor := owner
			actor.Incarnation = incarnation
			r := httptest.NewRequest(http.MethodGet, origin.String()+endpoint.path, nil)
			r.Header.Set("Authorization", "Bearer "+g.local.Secret)
			r = r.WithContext(session.WithActor(r.Context(), actor))
			w := httptest.NewRecorder()
			g.Handler().ServeHTTP(w, r)
			if w.Code != http.StatusOK || strings.Contains(w.Body.String(), strconv.Quote(endpoint.id)) != (incarnation == owner.Incarnation) {
				t.Errorf("%s as %s: %d %s", endpoint.path, incarnation, w.Code, w.Body.String())
			}
		}
	}
}

func TestCrewBuildForkKeepsVisibilityWithoutLink(t *testing.T) {
	home := t.TempDir()
	dir := seedFolder(t, home)
	g, origin := identityGateway(t, home, func(_ context.Context, info session.SessionInfo, _ string) (string, error) {
		return info.ID, nil
	})
	owner := session.Actor{Kind: "mcp", Account: true, User: testBrowserEmail, Incarnation: "original"}
	source := session.SessionInfo{ID: "session-build", Directory: dir, Harness: "claude", Transport: "acp", AgentSessionID: "source-native",
		CrewLink: &session.CrewLink{ThreadID: "thread", AgentID: "agent"}, StartedBy: &owner}
	if err := session.UpsertSession(t.Context(), g.store.DB, source); err != nil {
		t.Fatal(err)
	}
	request := func(method, path, body string, actor session.Actor) *httptest.ResponseRecorder {
		r := httptest.NewRequest(method, origin.String()+path, strings.NewReader(body))
		r.Header.Set("Authorization", "Bearer "+g.local.Secret)
		r = r.WithContext(session.WithActor(r.Context(), actor))
		w := httptest.NewRecorder()
		g.Handler().ServeHTTP(w, r)
		return w
	}
	recreated := owner
	recreated.Incarnation = "recreated"
	defer g.starting.Wait()
	for _, body := range []string{
		"{}", `{"id":"session-0123456789abcdef0123456789abcdef"}`,
	} {
		w := request(http.MethodPost, "/api/sessions/"+source.ID+"/fork", body, owner)
		var fork session.SessionInfo
		if err := json.Unmarshal(w.Body.Bytes(), &fork); w.Code != http.StatusOK || err != nil || fork.ID == "" {
			t.Fatalf("fork %s: %d %s (decode: %v)", body, w.Code, w.Body.String(), err)
		}
		stored, err := session.StoredSession(t.Context(), g.store.Reader, fork.ID)
		if err != nil || stored.CrewLink != nil {
			t.Fatalf("fork %s: link=%+v err=%v", body, stored.CrewLink, err)
		}
		path := "/api/sessions/" + fork.ID + "/conversation"
		if w := request(http.MethodGet, path, "", owner); w.Code != http.StatusOK {
			t.Fatalf("owner read: %d %s", w.Code, w.Body.String())
		}
		if w := request(http.MethodGet, path, "", recreated); w.Code != http.StatusNotFound {
			t.Errorf("recreated account read fork %s: %d %s", body, w.Code, w.Body.String())
		}
		if w := request(http.MethodGet, "/api/sessions?history=1", "", recreated); w.Code != http.StatusOK || strings.Contains(w.Body.String(), strconv.Quote(fork.ID)) {
			t.Errorf("recreated account history includes fork %s: %d %s", body, w.Code, w.Body.String())
		}
	}
}

func TestCrewBuildClaimsOrdinaryChatAndScopesItsBacklink(t *testing.T) {
	home := t.TempDir()
	dir := seedFolder(t, home)
	if err := os.WriteFile(filepath.Join(dir, "agentpack.toml"), nil, 0600); err != nil {
		t.Fatal(err)
	}
	var starts atomic.Int32
	g, origin := identityGateway(t, home, func(_ context.Context, info session.SessionInfo, _ string) (string, error) {
		starts.Add(1)
		return info.ID, nil
	})
	ctx := t.Context()
	node, err := g.nodeID(ctx)
	if err != nil {
		t.Fatal(err)
	}
	project := network.ProjectKey(ctx, "", node, dir)
	if project == "" {
		t.Fatal("manifest project has no key")
	}
	if _, err := g.store.DB.Exec("UPDATE sessions SET project_key=? WHERE directory=?", project, dir); err != nil {
		t.Fatal(err)
	}
	if _, err := g.store.DB.Exec("INSERT INTO users(email,incarnation) VALUES ('builder@example.com','build-owner')"); err != nil {
		t.Fatal(err)
	}
	owner := session.Actor{Kind: "mcp", Account: true, User: "builder@example.com", Incarnation: "build-owner"}
	build := state.CrewBuild{CrewBuildBrief: state.CrewBuildBrief{Machine: node, ProjectKey: project, Objective: "Fix the checkout", DoneWhen: "Checks pass", Verify: "go test ./..."}, ThreadID: "weekly", AgentID: "pip", Harness: "claude", SessionID: "session-9cea486f145948029c5d397cd4fad1e5"}
	wrong := build
	wrong.ProjectKey = "other"
	if err := g.claimCrewBuild(ctx, owner, wrong); !errors.Is(err, crew.ErrBuildRejected) {
		t.Fatal(err)
	}
	for range 2 {
		if err := g.claimCrewBuild(ctx, owner, build); err != nil {
			t.Fatal(err)
		}
	}
	g.starting.Wait()
	info, err := session.StoredSession(ctx, g.store.Reader, build.SessionID)
	if err != nil || starts.Load() != 1 || info.ParentID != "" || !info.Tools || !info.CodeMode || info.CrewLink == nil || *info.CrewLink != (session.CrewLink{ThreadID: "weekly", AgentID: "pip"}) {
		t.Fatalf("session %+v starts %d err %v", info, starts.Load(), err)
	}
	// The worker persists this owner once the ACP handshake names the native session.
	info.AgentSessionID = "native-build"
	if err := network.RememberACPConversationOwner(ctx, g.store, info, dir); err != nil {
		t.Fatalf("persist build owner: %v", err)
	}
	entries, _, _, err := network.StoredConversationTail(ctx, g.store.Reader, info.ID, 0)
	if err != nil || len(entries) != 1 {
		t.Fatal(entries, err)
	}
	prompt, err := network.PromptInputFromLog(entries[0].Payload)
	if err != nil || !strings.HasPrefix(prompt.Text, "Project: "+project+"\n\nObjective: Fix the checkout\n\nDone when: Checks pass\n\nVerify: go test ./...\n") || !strings.Contains(prompt.Text, "start Agentpack helpers with run_helper") {
		t.Fatal(prompt, err)
	}
	for _, path := range []string{"/api/sessions/" + info.ID, "/api/sessions/" + info.ID + "/conversation"} {
		for _, incarnation := range []string{"build-owner", "recreated"} {
			actor := owner
			actor.Incarnation = incarnation
			r := httptest.NewRequest(http.MethodGet, origin.String()+path, nil)
			r.Header.Set("Authorization", "Bearer "+g.local.Secret)
			r = r.WithContext(session.WithActor(r.Context(), actor))
			w := httptest.NewRecorder()
			g.Handler().ServeHTTP(w, r)
			want := http.StatusOK
			if incarnation != "build-owner" {
				want = http.StatusNotFound
			}
			if w.Code != want {
				t.Fatalf("%s %s: %d %s", path, incarnation, w.Code, w.Body.String())
			}
		}
	}
}

func TestCrewBuildTargetRefusesNonOwner(t *testing.T) {
	g, origin := identityGateway(t, t.TempDir(), nil)
	ctx := t.Context()
	if _, err := g.store.DB.Exec("UPDATE users SET incarnation='private-account' WHERE email=?", testBrowserEmail); err != nil {
		t.Fatal(err)
	}
	agent, err := g.store.SaveCrewAgent(ctx, "private-account", state.CrewAgent{Name: "Pip"})
	if err != nil {
		t.Fatal(err)
	}
	thread, err := g.store.SaveCrewThread(ctx, "private-account", state.CrewThread{}, []string{agent.ID})
	if err != nil {
		t.Fatal(err)
	}
	actor := session.Actor{Account: true, Incarnation: "private-account", StableNodeID: "another-node"}
	body, err := json.Marshal(state.CrewBuild{ThreadID: thread.ID, CrewBuildBrief: state.CrewBuildBrief{Objective: "private-objective"}})
	if err != nil {
		t.Fatal(err)
	}
	r := httptest.NewRequest(http.MethodPost, origin.String()+crewBuildStartPath, strings.NewReader(string(body)))
	r = r.WithContext(session.WithActor(r.Context(), actor))
	mux := http.NewServeMux()
	mux.HandleFunc("POST "+crewBuildStartPath, g.serveCrewBuildStart)
	queue := obs.NewQueue()
	w := httptest.NewRecorder()
	observeHTTP(mux, mux, queue, obs.Metadata{}).ServeHTTP(w, r)
	var event obs.Event
	select {
	case event = <-queue.Events:
	default:
		t.Fatal("target refusal was not recorded")
	}
	data, err := json.Marshal(event.Attrs)
	if err != nil || w.Code != http.StatusServiceUnavailable || event.Status != w.Code || event.Level != "error" ||
		!strings.Contains(string(data), "crew thread owner unavailable") || strings.Contains(string(data), "private-") {
		t.Fatalf("target response %d diagnostics %s (%v)", w.Code, data, err)
	}
}

func TestCrewSteerReachesOnlyTheOwnersBuild(t *testing.T) {
	home := t.TempDir()
	dir := seedFolder(t, home)
	g, _ := identityGateway(t, home, nil)
	ctx := t.Context()
	if _, err := g.store.DB.Exec("INSERT INTO users(email,incarnation) VALUES ('builder@example.com','build-owner'),('other@example.com','other-account')"); err != nil {
		t.Fatal(err)
	}
	starting := func(id, user, account string) state.CrewBuild {
		owner := session.Actor{Kind: "mcp", Account: true, User: user, Incarnation: account, Node: session.LocalHostname()}
		info := session.SessionInfo{ID: id, Directory: dir, Harness: "claude", Transport: "acp", ConversationState: "starting", StartedBy: &owner, StartedAt: time.Now()}
		if err := session.UpsertSession(ctx, g.store.DB, info); err != nil {
			t.Fatal(err)
		}
		return state.CrewBuild{SessionID: id, Title: "Disk fix"}
	}
	queueID := "crew-followup-SAMEMACHINEFOLLOWUP"
	mine := starting("session-0123456789abcdef0123456789abcdef", "builder@example.com", "build-owner")
	for range 2 {
		if got := g.SteerCrewBuild(ctx, "build-owner", mine, queueID, "Keep it on C:"); got.Status != "queued" || got.SessionID != mine.SessionID {
			t.Fatalf("same machine steer = %+v", got)
		}
	}
	var queued int
	if err := g.store.Reader.QueryRow("SELECT count(*) FROM conversation_events WHERE session_id=? AND kind='queued_prompt' AND json_extract(body,'$.payload.queueId')=?", mine.SessionID, queueID).Scan(&queued); err != nil || queued != 1 {
		t.Fatalf("coordinator queue holds %d copies (%v)", queued, err)
	}
	theirs := starting("session-fedcba9876543210fedcba9876543210", "other@example.com", "other-account")
	if got := g.SteerCrewBuild(ctx, "build-owner", theirs, "crew-followup-OTHERACCOUNTBUILD", "Read this"); got.Status != "failed" {
		t.Fatalf("steered another account's Build: %+v", got)
	}

	var forwarded *http.Request
	var body string
	g.mcpNodes = func(node string) http.Handler {
		return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			raw, _ := io.ReadAll(r.Body)
			forwarded, body = r, string(raw)
			if node != "peer-node" {
				http.Error(w, "wrong node", http.StatusBadGateway)
				return
			}
			_, _ = w.Write([]byte(`{"accepted":true,"queued":"x","delivered":true}`))
		})
	}
	remote := state.CrewBuild{SessionID: "session-remote", Machine: "peer-node"}
	if got := g.SteerCrewBuild(ctx, "build-owner", remote, "crew-followup-REMOTEFOLLOWUP0", "Stop"); got.Status != "steered" {
		t.Fatalf("remote steer = %+v", got)
	}
	actor, _ := session.ActorFrom(forwarded.Context())
	if forwarded.URL.Path != "/api/sessions/session-remote/conversation/prompt" || forwarded.Header.Get("Idempotency-Key") != "crew-followup-REMOTEFOLLOWUP0" ||
		body != `{"steer":true,"text":"Stop"}` || actor.User != "builder@example.com" || actor.Incarnation != "build-owner" {
		t.Fatalf("forwarded %s %v %s as %+v", forwarded.URL, forwarded.Header, body, actor)
	}
}
