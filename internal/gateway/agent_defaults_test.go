package gateway

import (
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"

	"github.com/olegpustovit/agentpack/internal/harness"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state"
)

func TestApplyAgentDefaultsSnapshots(t *testing.T) {
	g, _ := identityGateway(t, t.TempDir(), nil)
	if _, err := g.store.DB.Exec(`INSERT INTO agent_defaults(key,value) VALUES ('code_mode',1)`); err != nil {
		t.Fatal(err)
	}
	trueValue, falseValue := true, false
	for _, tc := range []struct {
		harness   string
		tools     *bool
		wantCode  bool
		wantShell bool
	}{
		{"claude", nil, true, true},
		{"claude", &trueValue, true, true},
		{"codex", nil, true, true},
		{"opencode", nil, true, true},
		{"cursor", nil, true, true},
		{"claude", &falseValue, false, false},
	} {
		info := session.SessionInfo{Harness: tc.harness, Transport: "acp"}
		if err := g.applyAgentDefaults(t.Context(), &info, tc.tools); err != nil {
			t.Fatalf("%s: %v", tc.harness, err)
		}
		if info.CodeMode != tc.wantCode || info.ReplaceShell != tc.wantShell {
			t.Fatalf("%s tools=%v: code=%v shell=%v, want code=%v shell=%v", tc.harness, tc.tools, info.CodeMode, info.ReplaceShell, tc.wantCode, tc.wantShell)
		}
	}
	if _, err := g.store.DB.Exec(`UPDATE agent_defaults SET value=0 WHERE key='code_mode'`); err != nil {
		t.Fatal(err)
	}
	info := session.SessionInfo{Harness: string(harness.Claude), Transport: "acp"}
	if err := g.applyAgentDefaults(t.Context(), &info, nil); err != nil {
		t.Fatal(err)
	}
	if info.CodeMode || info.ReplaceShell {
		t.Fatalf("code_mode off: %+v", info)
	}
}

func TestAgentDefaultsRoutes(t *testing.T) {
	g, origin := identityGateway(t, t.TempDir(), nil)
	testBrowserSession(t, g.auth, testBrowserEmail, "owner")
	testBrowserSession(t, g.auth, "member@example.com", "member")
	handler := g.Handler()
	original := state.AgentDefaults{AgentpackTools: true, ReplaceSubagents: true, CodeMode: true, RemoteCommands: true}
	unattended := state.AgentDefaults{AgentpackTools: true, ReplaceSubagents: true, BypassPermissions: true, AutoApproveHelpers: true, CodeMode: true, RemoteCommands: true}
	for _, tc := range []struct {
		method, token, body string
		status              int
		want                state.AgentDefaults
	}{
		{"GET", "member", "", 200, original},
		{"PUT", "member", `{"bypass_permissions":true}`, 403, state.AgentDefaults{}},
		{"PUT", "owner", `{"agentpack_tools":false,"unknown":false}`, 400, state.AgentDefaults{}},
		{"PUT", "owner", `{"auto_approve_helpers":null}`, 400, state.AgentDefaults{}},
		{"PUT", "owner", `{"bypass_permissions":true,"auto_approve_helpers":true}`, 200, unattended},
		{"PUT", "owner", `{"agentpack_tools":false}`, 200, state.AgentDefaults{ReplaceSubagents: true, BypassPermissions: true, AutoApproveHelpers: true, CodeMode: true, RemoteCommands: true}},
		{"PUT", "owner", `{"replace_subagents":false,"bypass_permissions":false}`, 200, state.AgentDefaults{AutoApproveHelpers: true, CodeMode: true, RemoteCommands: true}},
		{"PUT", "owner", `{"replace_shell":true}`, 400, state.AgentDefaults{}},
		{"PUT", "owner", `{"code_mode":true,"remote_commands":false}`, 200, state.AgentDefaults{AutoApproveHelpers: true, CodeMode: true}},
		{"GET", "member", "", 200, state.AgentDefaults{AutoApproveHelpers: true, CodeMode: true}},
	} {
		r := httptest.NewRequest(tc.method, origin.String()+"/api/agents/defaults", strings.NewReader(tc.body))
		r.Header.Set("Origin", origin.String())
		r.AddCookie(&http.Cookie{Name: "agentpack_session", Value: tc.token})
		w := httptest.NewRecorder()
		handler.ServeHTTP(w, r)
		if w.Code != tc.status {
			t.Fatalf("%s %s as %s: got %d %s, want %d", tc.method, tc.body, tc.token, w.Code, w.Body, tc.status)
		}
		if tc.status == http.StatusOK {
			var got state.AgentDefaults
			if err := json.Unmarshal(w.Body.Bytes(), &got); err != nil || got != tc.want {
				t.Fatalf("%s %s: got %s (%v), want %+v", tc.method, tc.body, w.Body, err, tc.want)
			}
		}
	}
}

func TestChatStartUsesAgentDefaults(t *testing.T) {
	home := t.TempDir()
	dir := seedFolder(t, home)
	g, origin := identityGateway(t, home, func(_ context.Context, info session.SessionInfo, _ string) (string, error) {
		return info.ID, nil
	})
	t.Cleanup(g.starting.Wait)
	testBrowserSession(t, g.auth, testBrowserEmail, "owner")
	handler := g.Handler()
	if _, err := g.store.DB.Exec(`INSERT INTO agent_defaults(key,value) VALUES ('agentpack_tools',0),('replace_subagents',0)`); err != nil {
		t.Fatal(err)
	}

	trueValue := true
	var last session.SessionInfo
	for _, tc := range []struct {
		id    string
		tools *bool
		want  bool
	}{
		{"", nil, false},
		{"", &trueValue, true},
		{"session-d7148a740d2c495991c792576427836d", nil, false},
		{"session-d7148a740d2c495991c792576427836e", &trueValue, true},
	} {
		input := chatStartRequest{ID: tc.id, Directory: dir, Harness: "claude", Mode: "default", Transport: "acp", Tools: tc.tools}
		r := httptest.NewRequest("POST", origin.String()+"/api/sessions", strings.NewReader(string(network.MustRawJSON(input))))
		r.Header.Set("Origin", origin.String())
		r.AddCookie(&http.Cookie{Name: "agentpack_session", Value: "owner"})
		w := httptest.NewRecorder()
		handler.ServeHTTP(w, r)
		var created session.SessionInfo
		if err := json.Unmarshal(w.Body.Bytes(), &created); w.Code != http.StatusOK || err != nil {
			t.Fatalf("start %q: %d %s (%v)", tc.id, w.Code, w.Body, err)
		}
		stored, err := session.StoredSession(t.Context(), g.store.Reader, created.ID)
		if err != nil || stored.Tools != tc.want || !stored.KeepNativeSubagents {
			t.Fatalf("start %q: tools=%v keep native subagents=%v err=%v", tc.id, stored.Tools, stored.KeepNativeSubagents, err)
		}
		last = stored
	}

	if _, err := g.store.DB.Exec(`DELETE FROM agent_defaults; INSERT INTO sessions(id) VALUES ('legacy-chat')`); err != nil {
		t.Fatal(err)
	}
	legacy, err := session.StoredSession(t.Context(), g.store.Reader, "legacy-chat")
	if err != nil || legacy.KeepNativeSubagents {
		t.Fatalf("legacy session should replace native subagents: %+v (%v)", legacy, err)
	}

	// Retrying the claimed start after the defaults change returns the original snapshot.
	input := chatStartRequest{ID: last.ID, Directory: dir, Harness: "claude", Mode: "default", Transport: "acp", Tools: &trueValue}
	retried, err := g.claimChatStart(t.Context(), session.BrowserActor(testBrowserEmail), input)
	if err != nil || !retried.KeepNativeSubagents {
		t.Fatalf("retry lost subagent snapshot: %+v (%v)", retried, err)
	}

	g.starting.Wait()
	if _, err := g.store.DB.Exec("UPDATE sessions SET ended_at=1 WHERE id=?", last.ID); err != nil {
		t.Fatal(err)
	}
	resumed, err := g.resumeSession(t.Context(), last.ID, "", "")
	if err != nil || !resumed.KeepNativeSubagents {
		t.Fatalf("resume lost subagent snapshot: %+v (%v)", resumed, err)
	}
}
