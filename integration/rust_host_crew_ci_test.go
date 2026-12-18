package integration

import (
	"context"
	"fmt"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"runtime"
	"sync/atomic"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/gateway/crew"
	"github.com/olegpustovit/agentpack/internal/native"
	"github.com/olegpustovit/agentpack/internal/state"
)

// TestRustCrewCIWakeGoParity polls one fake GitHub from Go's wake scheduler and the Rust
// gateway's: the first poll records the branch's check health, a later change claims a run.
// The Rust gateway resolves the token from the project's Git identity; a wake edit wakes
// its scheduler before the 15-second heartbeat.
func TestRustCrewCIWakeGoParity(t *testing.T) {
	host := rustHost(t)
	library := os.Getenv("AGENTPACK_RUST_DB")
	if library == "" || runtime.GOOS == "windows" {
		t.Skip("requires the native DB library and the Unix managed gateway fixture")
	}
	const token = "fixture-github-token"
	var health atomic.Value
	health.Store("in_progress")
	var unauthorized atomic.Int32
	github := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Header.Get("Authorization") != "Bearer "+token || r.URL.Path != "/repos/Owner/repo/commits/refs%2Fheads%2Fmain/check-runs" && r.URL.RawPath != "/repos/Owner/repo/commits/refs%2Fheads%2Fmain/check-runs" {
			unauthorized.Add(1)
			http.Error(w, "unexpected request", http.StatusNotFound)
			return
		}
		status, conclusion := "completed", "failure"
		if health.Load() == "in_progress" {
			status, conclusion = "in_progress", ""
		}
		fmt.Fprintf(w, `{"check_runs":[{"status":"completed","conclusion":"success"},{"status":%q,"conclusion":%q}]}`, status, conclusion)
	}))
	t.Cleanup(github.Close)

	root := t.TempDir()
	isolateCrewHome(t, root)
	t.Setenv("AGENTPACK_GITHUB_API_URL", github.URL)
	goHome, rustHome := filepath.Join(root, "go"), filepath.Join(root, "rust")
	seedCrewThreadWrites(t, goHome, "fixture-ci")
	now := time.Now().UnixMilli()
	execCrew(t, goHome,
		`UPDATE crew_threads SET node_id='fixture-ci',spec=json_set(spec,'$.archived_at',0) WHERE id='legacy'`,
		`UPDATE crew_agents SET spec=json_set(spec,'$.retired_at',0) WHERE id='lead'`,
		`INSERT INTO git_identities(id,account,label,secret) VALUES('fixture-identity','owner@example.com','Fixture','{"gh_token":"fixture-github-token"}')`,
		`INSERT INTO git_identity_defaults(account,identity_id) VALUES('owner@example.com','fixture-identity')`,
		`INSERT INTO sessions(id,node_id,transport,owner_email,started_by,project_key,directory,last_used) VALUES('session-ci-checkout','fixture-ci','acp','owner@example.com','{"incarnation":"owner-fixture"}','github.com/owner/repo','/fixture/repo',1)`,
		fmt.Sprintf(`INSERT INTO crew_wakes(id,account,thread_id,agent_id,spec) VALUES('ci','owner-fixture','legacy','lead',
			'{"schedule_key":"key-ci","id":"ci","agent_id":"lead","thread_id":"legacy","name":"CI","kind":"ci","spec":{"time":"","tz":"","project_key":"github.com/owner/repo","repo":"Owner/repo","branch":"main"},"enabled":true,"next_due":%d,"expires_at":%d,"rev":1}')`, now-1, now+86_400_000))
	if err := os.Mkdir(rustHome, 0700); err != nil {
		t.Fatal(err)
	}
	copyParityFile(t, filepath.Join(goHome, "state.db"), filepath.Join(rustHome, "state.db"), 0600)
	goStore, rustStore := openCrewThreadStore(t, goHome), openCrewThreadStore(t, rustHome)

	// Go's scheduler, with the token its gateway would resolve for this project.
	runGo := func() {
		t.Helper()
		ctx, cancel := context.WithCancel(t.Context())
		done := make(chan struct{})
		go func() {
			defer close(done)
			(&crew.WakeScheduler{Store: goStore, HTTPClient: http.DefaultClient, GitHubURL: github.URL,
				GitHubToken: func(context.Context, string, state.CrewWakeSchedule) (native.GitHubToken, error) {
					return native.NewGitHubToken(token), nil
				}}).Run(ctx)
		}()
		waitWake(t, goStore, func(w state.CrewWake) bool { return w.NextDue > time.Now().UnixMilli() })
		cancel()
		<-done
	}
	runGo()
	rust, _, _ := startManagedRust(t, installBrowserParity(t, root, host, library), rustHome)
	waitWake(t, rustStore, func(w state.CrewWake) bool { return w.NextDue > time.Now().UnixMilli() })
	compareCIWakes(t, goStore, rustStore, "pending")

	// The checks fail. Both runs are due again; only a wake edit wakes the Rust scheduler early.
	health.Store("failed")
	due := time.Now().UnixMilli() - 1
	for _, store := range []*state.Store{goStore, rustStore} {
		if _, err := store.DB.Exec("UPDATE crew_wakes SET runtime=json_set(runtime,'$.next_due',?) WHERE id='ci'", due); err != nil {
			t.Fatal(err)
		}
	}
	runGo()
	edited := time.Now()
	request, err := http.NewRequestWithContext(t.Context(), http.MethodPatch, "http://"+rust.Address+"/api/crew/wakes/ci", nil)
	if err != nil {
		t.Fatal(err)
	}
	request.Header.Set("Authorization", "Bearer "+rust.Secret)
	if response, err := http.DefaultClient.Do(request); err != nil {
		t.Fatal(err)
	} else {
		response.Body.Close()
	}
	waitWake(t, rustStore, func(w state.CrewWake) bool { return w.LastSlot != "" })
	if waited := time.Since(edited); waited > 10*time.Second {
		t.Fatalf("Rust scheduler waited %v after a wake edit", waited)
	}
	compareCIWakes(t, goStore, rustStore, "failed")
	if unauthorized.Load() != 0 {
		t.Fatalf("GitHub received %d requests without the project token", unauthorized.Load())
	}
}

func waitWake(t *testing.T, store *state.Store, done func(state.CrewWake) bool) {
	t.Helper()
	// Hang guard for a scheduler pass.
	for deadline := time.Now().Add(20 * time.Second); ; time.Sleep(50 * time.Millisecond) {
		w, err := store.CrewWake(t.Context(), "owner-fixture", "ci")
		if err != nil {
			t.Fatal(err)
		}
		if done(w) {
			return
		}
		if time.Now().After(deadline) {
			t.Fatalf("wake scheduler did not act: %+v", w)
		}
	}
}

func compareCIWakes(t *testing.T, goStore, rustStore *state.Store, ci string) {
	t.Helper()
	read := func(store *state.Store) state.CrewWake {
		w, err := store.CrewWake(t.Context(), "owner-fixture", "ci")
		if err != nil {
			t.Fatal(err)
		}
		// Poll times follow each scheduler's clock.
		w.NextDue, w.LastRunAt = 0, 0
		if ci == "failed" {
			runs, err := store.CrewWakeRuns(t.Context(), "owner-fixture", w)
			if err != nil || len(runs) != 1 || runs[0].Slot != w.LastSlot || runs[0].TurnID == "" {
				t.Fatalf("expected one claimed CI wake run: %+v (%v)", runs, err)
			}
			// Rust also dispatches the claimed turn. Compare the claim even if it already ran.
			w.LastStatus, w.ActiveTurn = "queued", runs[0].TurnID
			w.Failures, w.SilentRuns = 0, 0
		}
		return w
	}
	want, got := read(goStore), read(rustStore)
	if want != got || got.CIState != ci {
		t.Fatalf("CI wake differs\nGo   %+v\nRust %+v", want, got)
	}
}
