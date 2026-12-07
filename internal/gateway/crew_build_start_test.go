package gateway

import (
	"context"
	"errors"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"sync/atomic"
	"testing"

	"github.com/olegpustovit/agentpack/internal/gateway/crew"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state"
)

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
	if err != nil || starts.Load() != 1 || info.ParentID != "" || info.CrewLink == nil || *info.CrewLink != (session.CrewLink{ThreadID: "weekly", AgentID: "pip"}) {
		t.Fatalf("session %+v starts %d err %v", info, starts.Load(), err)
	}
	entries, _, _, err := network.StoredConversationTail(ctx, g.store.Reader, info.ID, 0)
	if err != nil || len(entries) != 1 {
		t.Fatal(entries, err)
	}
	prompt, err := network.PromptInputFromLog(entries[0].Payload)
	if err != nil || prompt.Text != "Project: "+project+"\n\nObjective: Fix the checkout\n\nDone when: Checks pass\n\nVerify: go test ./..." {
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
