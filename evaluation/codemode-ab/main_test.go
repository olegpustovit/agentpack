package main

import (
	"context"
	"encoding/json"
	"errors"
	"maps"
	"os"
	"path/filepath"
	"reflect"
	"slices"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/acp"
	"github.com/olegpustovit/agentpack/internal/session"
)

func TestStartRestoresOnlyChangedDefaults(t *testing.T) {
	failed := errors.New("request failed")
	for _, tc := range []struct {
		name      string
		fail      string
		wantError error
		wantCalls []string
	}{
		{"success", "", nil, []string{"read", "set", "start", "restore"}},
		{"failed set", "set", failed, []string{"read", "set", "restore"}},
		{"failed start", "start", failed, []string{"read", "set", "start", "restore"}},
		{"interrupt before start", "interrupt", context.Canceled, []string{"read", "set", "restore"}},
		{"interrupt during start", "start-interrupt", nil, []string{"read", "set", "start", "restore"}},
		{"retry restore", "restore", nil, []string{"read", "set", "start", "restore", "restore"}},
	} {
		t.Run(tc.name, func(t *testing.T) {
			ctx, cancel := context.WithCancel(t.Context())
			defer cancel()
			var calls []string
			defaults := map[string]bool{"agentpack_tools": true, "bypass_permissions": true, "code_mode": false, "remote_commands": true}
			call := func(ctx context.Context, method, path string, input, output any) error {
				if ctx.Err() != nil {
					t.Fatal("canceled context reached a mutation")
				}
				switch {
				case path == defaultsPath && method == "GET":
					calls = append(calls, "read")
					*output.(*map[string]bool) = maps.Clone(defaults)
				case path == defaultsPath && method == "PUT":
					settings := input.(map[string]bool)
					if _, ok := settings["code_mode"]; len(settings) != 1 || !ok {
						t.Fatalf("unexpected defaults write %v", settings)
					}
					maps.Copy(defaults, settings)
					if settings["code_mode"] {
						calls = append(calls, "set")
						if tc.fail == "interrupt" {
							cancel()
						}
						if tc.fail == "set" {
							return failed
						}
					} else {
						if calls[len(calls)-1] != "restore" && tc.fail == "restore" {
							calls = append(calls, "restore")
							return failed
						}
						calls = append(calls, "restore")
						*output.(*map[string]bool) = maps.Clone(defaults)
					}
				case path == "/api/sessions" && method == "POST":
					calls = append(calls, "start")
					if tc.fail == "start" {
						return failed
					}
					if tc.fail == "start-interrupt" {
						cancel()
					}
					*output.(*session.SessionInfo) = session.SessionInfo{ID: input.(startRequest).ID, Tools: true, CodeMode: true, ReplaceShell: true}
				default:
					t.Fatalf("unexpected request %s %s", method, path)
				}
				return nil
			}
			err := start(ctx, call, arm{"B", true}, startRequest{ID: "parent"}, false, 0)
			if !errors.Is(err, tc.wantError) || !reflect.DeepEqual(calls, tc.wantCalls) || defaults["code_mode"] || !defaults["bypass_permissions"] {
				t.Fatalf("start returned %v, calls %v, defaults %v", err, calls, defaults)
			}
		})
	}
}

func TestFinishWaitsThroughStartupAndBackgroundWork(t *testing.T) {
	states := []session.SessionInfo{
		{ConversationState: "starting"},
		{ConversationState: "idle", Waiting: []acp.WaitItem{{}}},
		{ConversationState: "idle"}, // the first prompt hasn't run yet
		{ConversationState: "working"},
		{ConversationState: "idle"},
	}
	var reads, usageReads int
	call := func(_ context.Context, _ string, path string, _, output any) error {
		if path == "/api/sessions/parent" {
			*output.(*session.SessionInfo) = states[reads]
			reads++
			return nil
		}
		if usageReads++; usageReads == 2 {
			*output.(*struct{ Sessions []usage }) = struct{ Sessions []usage }{[]usage{{ID: "parent", Model: opus, Turns: 1}}}
		}
		return nil
	}
	outcome, metrics, err := finish(t.Context(), call, "parent", time.Now(), 0)
	if err != nil || outcome != "idle" || metrics == nil || metrics.Turns != 1 || reads != len(states) {
		t.Fatalf("got %q, %v, %v after %d session reads", outcome, metrics, err, reads)
	}
}

func TestFinishNeverApproves(t *testing.T) {
	var methods []string
	call := func(_ context.Context, method, path string, _, output any) error {
		methods = append(methods, method)
		if path == "/api/sessions/parent" {
			output.(*session.SessionInfo).ConversationState = "needs_you"
		}
		return nil
	}
	outcome, metrics, err := finish(t.Context(), call, "parent", time.Now(), 0)
	if err != nil || outcome != "needs_you" || metrics != nil || !slices.Equal(methods, []string{"GET", "GET"}) {
		t.Fatalf("got %q, %v, %v, methods %v", outcome, metrics, err, methods)
	}
}

func TestStopTreeSkipsEndedAndUnrelatedSessions(t *testing.T) {
	var stopped, closed []string
	call := func(_ context.Context, method, path string, _, output any) error {
		if method == "POST" {
			stopped = append(stopped, path)
			return nil
		}
		if method == "PATCH" {
			closed = append(closed, path)
			return nil
		}
		*output.(*[]session.SessionInfo) = []session.SessionInfo{
			{ID: "other"}, {ID: "child", ParentID: "parent", NodeID: "peer"},
			{ID: "finished", ParentID: "child", EndedAt: time.Now()},
			{ID: "grandchild", ParentID: "child", NodeID: "peer"},
		}
		return nil
	}
	err := stopTree(t.Context(), call, "parent", "")
	want := []string{"/api/sessions/parent/stop", "/api/sessions/child/stop", "/api/sessions/grandchild/stop"}
	wantClosed := []string{"/api/sessions/parent", "/api/sessions/child", "/api/sessions/finished", "/api/sessions/grandchild"}
	if err != nil || !slices.Equal(stopped, want) || !slices.Equal(closed, wantClosed) {
		t.Fatalf("stopTree: %v, stopped %v, closed %v", err, stopped, closed)
	}
}

func TestCheckOutputs(t *testing.T) {
	for _, tc := range []struct {
		task, name, text, token string
		pass                    bool
	}{
		{"fan-out", "summary.txt", "893\nRiga\ncopper\n", "", true},
		{"fan-out", "summary.txt", "893\nRiga\n", "", false},
		{"two-machines", "machines.txt", "gigacomp sample\nMEGACOMP sample\n", "sample", true},
		{"two-machines", "machines.txt", "gigacomp sample\nMEGACOMP stale\n", "sample", false},
		{"coding", "clamp_test.go", "replaced test", "", false},
	} {
		dir := t.TempDir()
		if err := os.WriteFile(filepath.Join(dir, tc.name), []byte(tc.text), 0600); err != nil {
			t.Fatal(err)
		}
		if check(t.Context(), dir, tc.task, tc.token) != tc.pass {
			t.Errorf("%s checker got wrong verdict for %q", tc.task, tc.text)
		}
	}
}

func TestCheckChildren(t *testing.T) {
	peer := node{ID: "kyiv"}
	children := []session.SessionInfo{{NodeID: peer.ID}}
	metrics := []usage{{Model: "claude-sonnet-5-5"}}
	if !checkChildren("two-machines", arm{name: "A"}, peer, children, metrics) {
		t.Fatal("remote Sonnet helper failed validation")
	}
	if checkChildren("two-machines", arm{name: "A"}, node{ID: "other"}, children, metrics) ||
		checkChildren("two-machines", arm{name: "B", code: true}, peer, children, metrics) ||
		checkChildren("fan-out", arm{name: "A"}, peer, nil, nil) {
		t.Fatal("incorrect helper topology passed")
	}
}

func TestRequireVersion(t *testing.T) {
	for _, version := range []string{"0.14.5-dev.390", "", "dev.410"} {
		if requireVersion("test", version) == nil {
			t.Errorf("accepted %q", version)
		}
	}
	for _, version := range []string{"v0.14.5-dev.410", "0.14.5-dev.411", "0.14.5"} {
		if err := requireVersion("test", version); err != nil {
			t.Error(err)
		}
	}
}

func TestAwaitSyncWaitsForANewPull(t *testing.T) {
	since := time.Now()
	reads := 0
	call := func(_ context.Context, _, _ string, _, output any) error {
		reads++
		output.(*topology).Contacts = map[string]contact{
			"peer": {LastSync: since.Add(time.Duration(reads - 1))},
		}
		return nil
	}
	if err := awaitSync(t.Context(), call, "peer", since, 0); err != nil || reads != 2 {
		t.Fatalf("awaitSync returned %v after %d reads", err, reads)
	}
}

func TestFinishDetectsAgentErrorWithoutUsage(t *testing.T) {
	call := func(_ context.Context, _, path string, _, output any) error {
		switch path {
		case "/api/sessions/parent":
			*output.(*session.SessionInfo) = session.SessionInfo{ConversationState: "idle", LastEventAt: time.Now()}
		case "/api/sessions/parent/conversation":
			*output.(*[]acp.LogEntry) = []acp.LogEntry{{Kind: "turn_end", Payload: []byte(`{"stopReason":"error"}`)}}
		}
		return nil
	}
	outcome, metrics, err := finish(t.Context(), call, "parent", time.Now(), 0)
	if err != nil || outcome != "agent_error" || metrics != nil {
		t.Fatalf("got %q, %v, %v", outcome, metrics, err)
	}
}

func TestApproveRemoteShellAnswersOnlyRemoteShellPrompts(t *testing.T) {
	entry := func(kind, payload string) acp.LogEntry {
		return acp.LogEntry{Kind: kind, Payload: json.RawMessage(payload)}
	}
	for _, tc := range []struct {
		name    string
		entries []acp.LogEntry
		want    []string
	}{
		{"remote sh", []acp.LogEntry{
			entry("permission_request", `{"requestId":"done","toolCallId":"sh-1","summary":"kyiv-grid: ls"}`),
			entry("permission_result", `{"requestId":"done","optionId":"allow"}`),
			entry("permission_request", `{"requestId":"p2","toolCallId":"sh-2","summary":"kyiv-grid: hostname"}`),
		}, []string{"p2"}},
		{"agent's own prompt", []acp.LogEntry{entry("permission_request", `{"requestId":"p","toolCallId":"toolu_1","summary":"kyiv-grid: rm"}`)}, nil},
		{"other machine", []acp.LogEntry{entry("permission_request", `{"requestId":"p","toolCallId":"sh-1","summary":"oracle: ls"}`)}, nil},
	} {
		t.Run(tc.name, func(t *testing.T) {
			var answered []string
			call := func(_ context.Context, method, _ string, input, output any) error {
				if method == "POST" {
					answered = append(answered, input.(map[string]string)["request_id"])
					return nil
				}
				*output.(*[]acp.LogEntry) = tc.entries
				return nil
			}
			ok, err := approveRemoteShell(t.Context(), call, "parent", "kyiv-grid")
			if err != nil || ok != (tc.want != nil) || !slices.Equal(answered, tc.want) {
				t.Fatalf("approved %v, %v, answered %v", ok, err, answered)
			}
		})
	}
}
