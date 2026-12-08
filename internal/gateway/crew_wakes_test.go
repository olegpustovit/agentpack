package gateway

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"net/http"
	"net/http/httptest"
	"path/filepath"
	"strings"
	"testing"

	"github.com/olegpustovit/agentpack/internal/registry"
	"github.com/olegpustovit/agentpack/internal/state"
)

func TestCrewMainReleaseFromEnrolledSuccessor(t *testing.T) {
	ctx := t.Context()
	home := t.TempDir()
	g, _ := identityGateway(t, home, nil)
	if err := g.store.BindNode(ctx, "old-main"); err != nil {
		t.Fatal(err)
	}
	if err := g.store.SetMain(ctx, state.MainState{}, home); err != nil {
		t.Fatal(err)
	}
	library, err := registry.NewWithStore(g.store, filepath.Join(home, "registry"))
	if err != nil {
		t.Fatal(err)
	}
	g.options.Library.Store = library
	if err := g.enrollPeer(ctx, "next-main", false); err != nil {
		t.Fatal(err)
	}
	mux := http.NewServeMux()
	g.registerStateSync(mux)
	call := func(peer string, epoch int, want int) state.CrewAuthority {
		t.Helper()
		r := httptest.NewRequest(http.MethodPost, "/api/sync/main/release", strings.NewReader(fmt.Sprintf(`{"crew_epoch":%d}`, epoch)))
		r = r.WithContext(context.WithValue(r.Context(), replicaPeerKey{}, peer))
		response := httptest.NewRecorder()
		mux.ServeHTTP(response, r)
		if response.Code != want {
			t.Fatalf("release for %q: %d want %d: %s", peer, response.Code, want, response.Body)
		}
		var release state.CrewAuthority
		if want == http.StatusOK {
			if err := json.Unmarshal(response.Body.Bytes(), &release); err != nil {
				t.Fatal(err)
			}
		}
		return release
	}
	// The generic switch can replicate before the CLI retries an unreachable old Main.
	if _, err := g.store.DB.ExecContext(ctx, "UPDATE mesh_settings SET value='next-main' WHERE key='main_node'; UPDATE mesh_settings SET value='2' WHERE key='main_epoch'"); err != nil {
		t.Fatal(err)
	}
	historical, err := g.store.MainAtEpoch(ctx, 1)
	if err != nil || historical != "old-main" {
		t.Fatalf("incumbent history = %q: %v", historical, err)
	}
	call("unknown", 1, http.StatusForbidden)
	call("next-main", 2, http.StatusConflict)
	release := call("next-main", 1, http.StatusOK)
	again := call("next-main", 1, http.StatusOK)
	if release.ReleasedTo != "next-main" || release.ReleaseWatermark == 0 || again.ReleaseWatermark != release.ReleaseWatermark {
		t.Fatalf("release: %+v then %+v", release, again)
	}
	cursor, err := g.store.Replicator().Position(ctx, release.ReleaseOrigin)
	if err != nil || cursor != release.ReleaseWatermark {
		t.Fatalf("watermark %d at cursor %d: %v", release.ReleaseWatermark, cursor, err)
	}
	if _, err := g.store.ClaimCrewAuthority(ctx, 1); !errors.Is(err, state.ErrCrewUnavailable) {
		t.Fatalf("released incumbent reclaimed: %v", err)
	}
	roles, err := g.store.Main(ctx)
	if err != nil || roles.MainNode != "next-main" || roles.Epoch != 2 || roles.Released {
		t.Fatalf("crew release changed generic Main: %+v %v", roles, err)
	}
}

func TestCrewWakeUsesProjectGitIdentity(t *testing.T) {
	g, _ := identityGateway(t, t.TempDir(), nil)
	ctx := t.Context()
	store := g.store
	const email = "ci@example.test"
	const account = "ci-account"
	const repo = "github.com/acme/project"
	_, err := store.DB.ExecContext(ctx, "INSERT INTO users(email,incarnation) VALUES (?,?)", email, account)
	if err != nil {
		t.Fatal(err)
	}
	creds := store.Credentials()
	for _, id := range []string{"default", "repo", "folder"} {
		err := creds.InsertGitIdentity(ctx, state.GitIdentity{ID: id, Account: email, Name: "Author", Email: email, Secret: state.GitIdentitySecret{GHToken: id + "-token"}})
		if err != nil {
			t.Fatal(err)
		}
	}
	if err := creds.SetGitIdentityDefault(ctx, email, "default"); err != nil {
		t.Fatal(err)
	}
	dir := t.TempDir()
	node, err := store.NodeID(ctx)
	if err != nil {
		t.Fatal(err)
	}
	spec := state.CrewWakeSchedule{ProjectKey: repo}
	if _, err := g.crewWakeGitHubToken(ctx, account, spec); err == nil {
		t.Fatal("used a token without an account-owned project")
	}
	_, err = store.DB.ExecContext(ctx, `INSERT INTO sessions(id,directory,node_id,owner_email,started_by,project_key)
 VALUES ('build',?,?,?,json_object('incarnation',?),?)`, dir, node, email, account, repo)
	if err != nil {
		t.Fatal(err)
	}
	assertToken := func(want string) {
		t.Helper()
		token, err := g.crewWakeGitHubToken(ctx, account, spec)
		if err != nil || token != want+"-token" {
			t.Fatalf("did not select %s identity: %v", want, err)
		}
	}
	bind := func(b state.GitIdentityBinding) {
		t.Helper()
		if err := creds.SetGitIdentityBinding(ctx, email, b, nil); err != nil {
			t.Fatal(err)
		}
	}
	assertToken("default")
	bind(state.GitIdentityBinding{Scope: "repo", Target: "github.com/Acme/Project", IdentityID: "repo"})
	assertToken("repo")
	bind(state.GitIdentityBinding{Scope: "folder", Target: dir, NodeID: node, IdentityID: "folder"})
	assertToken("folder")
	bind(state.GitIdentityBinding{Scope: "folder", Target: dir, NodeID: node})
	if _, err := g.crewWakeGitHubToken(ctx, account, spec); err == nil {
		t.Fatal("machine binding fell back to an account token")
	}
}
