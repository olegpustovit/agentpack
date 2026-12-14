package crew

import (
	"context"
	"fmt"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync/atomic"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/native"
	"github.com/olegpustovit/agentpack/internal/state"
)

func TestWakeCIPollsOnlyStateChanges(t *testing.T) {
	s, now, a, thread := wakeFixture(t)
	var requests, mode atomic.Int64
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		requests.Add(1)
		if r.Method != "GET" || r.URL.EscapedPath() != "/repos/owner/project/commits/refs%2Fheads%2Ftopic%2Fwork/check-runs" || r.Header.Get("Authorization") != "Bearer test-token" {
			t.Errorf("unexpected provider request: %s %s", r.Method, r.URL)
		}
		switch mode.Load() {
		case 0:
			if r.URL.Query().Get("page") == "1" {
				w.Header().Set("Link", `<http://different.invalid/>; rel="next"`)
			}
			_, _ = fmt.Fprint(w, `{"check_runs":[{"status":"completed","conclusion":"success","name":"private text"}]}`)
		case 1:
			_, _ = fmt.Fprint(w, `{"check_runs":[{"status":"in_progress"}]}`)
		case 2:
			_, _ = fmt.Fprint(w, `{"check_runs":[{"status":"in_progress"},{"status":"completed","conclusion":"failure"}]}`)
		case 3:
			http.Redirect(w, r, "/token-trap", http.StatusFound)
		default:
			http.Error(w, "private text with test-token", http.StatusUnauthorized)
		}
	}))
	defer server.Close()
	spec := state.CrewWakeSchedule{ProjectKey: "github.com/owner/project", Repo: "owner/project", Branch: "topic/work"}
	s.HTTPClient, s.GitHubURL = server.Client(), server.URL
	s.GitHubToken = func(_ context.Context, account string, got state.CrewWakeSchedule) (native.GitHubToken, error) {
		if account != wakeOwner || got != spec {
			t.Fatalf("token scope: %q %+v", account, got)
		}
		return native.NewGitHubToken("test-token"), nil
	}
	w := createWake(t, s, a, thread, "ci", spec)
	tickWake(t, s)
	if requests.Load() != 2 {
		t.Fatalf("expected two pages, got %d", requests.Load())
	}
	wakeRuns(t, s, w, 0)
	*now = now.Add(4 * time.Minute)
	tickWake(t, s)
	if requests.Load() != 2 {
		t.Fatal("polled too early")
	}
	mode.Store(1)
	*now = now.Add(time.Minute)
	tickWake(t, s)
	wakeRuns(t, s, w, 1)
	finishWake(t, s, w, "completed", true)
	*now = now.Add(wakePoll)
	tickWake(t, s)
	wakeRuns(t, s, w, 1)
	mode.Store(2)
	*now = now.Add(wakePoll)
	tickWake(t, s)
	wakeRuns(t, s, w, 1)
	*now = now.Add(wakePoll)
	tickWake(t, s)
	wakeRuns(t, s, w, 2)
	finishWake(t, s, w, "completed", true)
	mode.Store(3)
	*now = now.Add(wakePoll)
	tickWake(t, s)
	mode.Store(4)
	for range 8 {
		*now = now.Add(wakePoll)
		tickWake(t, s)
	}
	w = currentWake(t, s, w.ID)
	if w.Enabled || w.Failures != 3 || w.LastStatus != "failed" {
		t.Fatalf("failed polls: %+v", w)
	}
	wakeRuns(t, s, w, 5)
	items, _, err := s.Store.CrewItems(t.Context(), wakeOwner, thread.ID, 0, 20)
	wakeOK(t, err)
	for _, item := range items {
		if strings.Contains(string(item.Body), "private text") || strings.Contains(string(item.Body), "test-token") {
			t.Fatalf("provider content in item: %s", item.Body)
		}
	}
	for _, bad := range []state.CrewWakeSchedule{
		{ProjectKey: spec.ProjectKey, Repo: "other/project", Branch: spec.Branch},
		{ProjectKey: spec.ProjectKey, Repo: spec.Repo, Branch: "../../hi"},
		{ProjectKey: spec.ProjectKey, Repo: spec.Repo, Branch: "topic\\escape"},
	} {
		if _, err := s.checkGitHub(t.Context(), wakeOwner, bad); err == nil {
			t.Errorf("accepted %+v", bad)
		}
	}
}
