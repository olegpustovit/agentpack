package gateway

import (
	"bytes"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"testing"

	"github.com/olegpustovit/agentpack/internal/state"
)

func TestGitIdentityTargetBindingRoutes(t *testing.T) {
	g, origin := identityGateway(t, t.TempDir(), nil)
	testBrowserSession(t, g.auth, testBrowserEmail, "git-target-owner")
	testBrowserSession(t, g.auth, "member@example.com", "git-target-member")
	folder := t.TempDir()
	handler := g.Handler()
	call := func(token, method string, body any, status int) {
		t.Helper()
		data, err := json.Marshal(body)
		if err != nil {
			t.Fatal(err)
		}
		r := httptest.NewRequest(method, origin.String()+"/api/git-identity-bindings/target", bytes.NewReader(data))
		r.Header.Set("Origin", origin.String())
		r.AddCookie(&http.Cookie{Name: "agentpack_session", Value: token})
		w := httptest.NewRecorder()
		handler.ServeHTTP(w, r)
		if w.Code != status {
			t.Fatalf("%s %s: got %d, want %d (%s)", method, data, w.Code, status, w.Body)
		}
	}

	const owner = "git-target-owner"
	folderBinding := map[string]string{"scope": "folder", "target": folder, "identity": ""}
	call("git-target-member", "PUT", folderBinding, http.StatusForbidden)
	call(owner, "PUT", folderBinding, http.StatusOK)
	call(owner, "PUT", map[string]string{"scope": "repo", "target": "Code.example/acme/api.git", "identity": ""}, http.StatusOK)
	call(owner, "PUT", map[string]string{"scope": "owner", "target": "Code.example/acme", "identity": ""}, http.StatusOK)
	call(owner, "PUT", map[string]string{"scope": "repo", "target": "code.example/acme/*", "identity": ""}, http.StatusBadRequest)
	call(owner, "PUT", map[string]string{"scope": "folder", "target": "relative"}, http.StatusBadRequest)
	call(owner, "PUT", map[string]string{"scope": "repo", "target": "code.example/acme/other", "identity": "missing"}, http.StatusNotFound)

	call(owner, "DELETE", map[string]string{"scope": "folder", "target": folder}, http.StatusOK)
	rows, err := g.store.Credentials().GitIdentityBindings(t.Context(), testBrowserEmail)
	if err != nil || len(rows) != 2 || rows[0] != (state.GitIdentityBinding{Scope: "owner", Target: "code.example/acme"}) ||
		rows[1] != (state.GitIdentityBinding{Scope: "repo", Target: "code.example/acme/api"}) {
		t.Fatalf("remaining bindings = %+v (%v)", rows, err)
	}
	call(owner, "DELETE", map[string]string{"scope": "owner", "target": "code.example/acme"}, http.StatusOK)
	call(owner, "DELETE", map[string]string{"scope": "repo", "target": "code.example/acme/api"}, http.StatusOK)
	rows, err = g.store.Credentials().GitIdentityBindings(t.Context(), testBrowserEmail)
	if err != nil || len(rows) != 0 {
		t.Fatalf("remaining bindings = %+v (%v)", rows, err)
	}
}
