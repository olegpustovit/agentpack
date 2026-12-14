package gateway

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"net/http"
	"net/http/httptest"
	"net/url"
	"strings"
	"testing"

	"github.com/olegpustovit/agentpack/internal/gateway/projectartifacts"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/registry"
	"github.com/olegpustovit/agentpack/internal/session"
)

func TestLibraryRoutesPreserveTrustAndPersistRename(t *testing.T) {
	home, directory := t.TempDir(), t.TempDir()
	auth, err := testGatewayAuth(t, home)
	if err != nil {
		t.Fatal(err)
	}
	store, err := registry.New(home)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() {
		if err := store.Close(); err != nil {
			t.Error(err)
		}
	})
	if err := remember(home, session.SessionInfo{Directory: directory, Harness: "claude"}); err != nil {
		t.Fatal(err)
	}
	origin, _ := url.Parse("http://127.0.0.1:7420")
	called := 0
	bootstrapped := 0
	const previewDigest = "sha256:reviewed-project"
	checkDigest := func(digest string) error {
		if digest != previewDigest {
			return errors.New("reviewed digest was not forwarded")
		}
		return registry.ErrPreviewChanged
	}
	g := &Gateway{store: auth.store, auth: auth, origin: origin, local: network.NodeRecord{Secret: strings.Repeat("x", 64)}, options: GatewayOptions{Home: home, Library: projectartifacts.LibraryOptions{
		Store:     store,
		Bootstrap: func() error { bootstrapped++; return nil },
		Save: func(_ context.Context, input projectartifacts.SaveAgentpackInput) (projectartifacts.SavedAgentpack, error) {
			called++
			pack, revision, err := store.Capture(registry.CaptureInput{Project: input.Directory, Name: input.Name,
				Manifest: []byte("name = 'fixture'\n[dependencies]\n"), Lock: []byte("lockfile_version = 2\n")})
			return projectartifacts.SavedAgentpack{Agentpack: pack, Revision: revision}, err
		},
		DraftState: func(_ context.Context, draft registry.Draft) (registry.DraftState, error) {
			return registry.DraftState{Pins: map[string]registry.PackagePin{}, CurrentDiff: &registry.DiffResult{Add: []string{"github.com/example/skill"}, PreviewDigest: previewDigest}}, nil
		},
		Restore: func(_ context.Context, _, _, _ string, _ bool, digest string) error {
			return checkDigest(digest)
		},
	}}}
	g.options.Install = func(_ context.Context, _, _ string, _ bool, digest string) error {
		return checkDigest(digest)
	}
	handler := g.Handler()
	request := func(method, path string, body any, authenticated bool) *httptest.ResponseRecorder {
		t.Helper()
		data, err := json.Marshal(body)
		if err != nil {
			t.Fatal(err)
		}
		r := httptest.NewRequest(method, origin.String()+path, bytes.NewReader(data))
		if authenticated {
			r.Header.Set("Authorization", "Bearer "+g.local.Secret)
		} else {
			r.Header.Set("Origin", origin.String())
		}
		w := httptest.NewRecorder()
		handler.ServeHTTP(w, r)
		return w
	}
	input := projectartifacts.SaveAgentpackInput{Directory: directory, Name: "Review"}
	if w := request("POST", "/api/library/agentpacks", input, false); w.Code != http.StatusUnauthorized || called != 0 {
		t.Fatalf("unauthenticated capture: %d %s", w.Code, w.Body.String())
	}
	if w := request("POST", "/api/library/agentpacks", projectartifacts.SaveAgentpackInput{Directory: t.TempDir()}, true); w.Code != http.StatusBadRequest || called != 0 {
		t.Fatalf("untrusted capture: %d %s", w.Code, w.Body.String())
	}
	w := request("POST", "/api/library/agentpacks", input, true)
	if w.Code != http.StatusOK {
		t.Fatal(w.Code, w.Body.String())
	}
	var saved projectartifacts.SavedAgentpack
	if err := json.Unmarshal(w.Body.Bytes(), &saved); err != nil {
		t.Fatal(err)
	}
	path := "/api/library/agentpacks/" + saved.Agentpack.ID
	if w := request("PATCH", path, map[string]string{"name": "Team review"}, true); w.Code != http.StatusOK {
		t.Fatal(w.Code, w.Body.String())
	}
	w = request("GET", path, nil, true)
	if w.Code != http.StatusOK || !strings.Contains(w.Body.String(), "Team review") || !strings.Contains(w.Body.String(), saved.Revision.ID) {
		t.Fatal(w.Code, w.Body.String())
	}
	w = request("GET", "/api/library/packages", nil, true)
	if w.Code != http.StatusOK {
		t.Fatalf("Library package route: %d %s", w.Code, w.Body.String())
	}
	w = request("GET", "/api/library/agentpacks", nil, true)
	if w.Code != http.StatusOK || !strings.Contains(w.Body.String(), saved.Agentpack.ID) {
		t.Fatal(w.Code, w.Body.String())
	}
	if bootstrapped != 2 {
		t.Fatalf("Library list routes did not bootstrap: %d", bootstrapped)
	}
	identity, err := network.FolderIdentity(directory)
	if err != nil {
		t.Fatal(err)
	}
	w = request("POST", "/api/library/drafts", registry.DraftInput{Item: "github.com/example/skill@" + strings.Repeat("a", 40), Node: "local", Directory: directory, Reason: "Offline", FolderIdentity: identity}, true)
	if w.Code != http.StatusOK {
		t.Fatal(w.Code, w.Body.String())
	}
	var draft registry.Draft
	if err := json.Unmarshal(w.Body.Bytes(), &draft); err != nil {
		t.Fatal(err)
	}
	w = request("POST", "/api/library/drafts/"+draft.ID+"/review", map[string]any{}, true)
	var review registry.DraftReview
	if err := json.Unmarshal(w.Body.Bytes(), &review); err != nil || w.Code != http.StatusOK || !review.Ready || review.Diff == nil || review.Diff.PreviewDigest != previewDigest {
		t.Fatal(w.Code, w.Body.String(), err)
	}
	if called != 1 {
		t.Fatal("review applied a draft")
	}
	for _, write := range []string{"/api/packages", path + "/revisions/" + saved.Revision.ID + "/restore"} {
		body := map[string]any{"directory": directory, "preview_digest": review.Diff.PreviewDigest, "restart": false}
		if write == "/api/packages" {
			body["spec"] = draft.Item
		}
		w = request("POST", write, body, true)
		if w.Code != http.StatusConflict {
			t.Fatalf("stale preview at %s: %d %s", write, w.Code, w.Body.String())
		}
	}
	draft.FolderIdentity = "replaced-directory"
	w = request("POST", "/api/library/draft-state", draft, true)
	var state registry.DraftState
	if err := json.Unmarshal(w.Body.Bytes(), &state); err != nil || w.Code != http.StatusOK || state.CurrentDiff != nil {
		t.Fatal("replaced folder was read", w.Code, w.Body.String(), err)
	}
	if w := request("DELETE", "/api/library/drafts/"+draft.ID, nil, true); w.Code != http.StatusOK {
		t.Fatal(w.Code, w.Body.String())
	}
	w = request("GET", "/api/library/drafts", nil, true)
	if w.Code != http.StatusOK || strings.Contains(w.Body.String(), draft.ID) {
		t.Fatal(w.Code, w.Body.String())
	}
}

func TestLibraryAgentpacksIncludeRevisionsInOneCall(t *testing.T) {
	home := t.TempDir()
	auth, err := testGatewayAuth(t, home)
	if err != nil {
		t.Fatal(err)
	}
	store, err := registry.New(home)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() {
		if err := store.Close(); err != nil {
			t.Error(err)
		}
	})
	revisions := map[string]string{}
	for _, name := range []string{"Review", "Ops"} {
		pack, revision, err := store.Capture(registry.CaptureInput{Name: name, Project: t.TempDir(), Manifest: []byte("name = 'fixture'\n[dependencies]\n"), Lock: []byte("lockfile_version = 2\n")})
		if err != nil {
			t.Fatal(err)
		}
		revisions[pack.ID] = revision.ID
	}
	origin, _ := url.Parse("http://127.0.0.1:7420")
	g := &Gateway{store: auth.store, auth: auth, origin: origin, local: network.NodeRecord{Secret: strings.Repeat("x", 64)}, options: GatewayOptions{Home: home, Library: projectartifacts.LibraryOptions{Store: store, Bootstrap: func() error { return nil }}}}
	r := httptest.NewRequest("GET", origin.String()+"/api/library/agentpacks?include=revisions", nil)
	r.Header.Set("Authorization", "Bearer "+g.local.Secret)
	w := httptest.NewRecorder()
	g.Handler().ServeHTTP(w, r)
	if w.Code != http.StatusOK {
		t.Fatal(w.Code, w.Body.String())
	}
	var rows []struct {
		Agentpack registry.Agentpack
		Revisions []registry.Revision
	}
	if err := json.Unmarshal(w.Body.Bytes(), &rows); err != nil {
		t.Fatal(err)
	}
	if len(rows) != 2 {
		t.Fatalf("rows: %d %s", len(rows), w.Body.String())
	}
	for _, row := range rows {
		found := false
		for _, rev := range row.Revisions {
			found = found || rev.ID == revisions[row.Agentpack.ID]
		}
		if !found {
			t.Fatalf("pack %s missing its revision: %s", row.Agentpack.ID, w.Body.String())
		}
	}
}

func TestLibraryPeerRoutesAreBounded(t *testing.T) {
	for _, test := range []struct {
		method, path string
		want         bool
	}{
		{"GET", "/api/library/packages", true},
		{"GET", "/api/library/agentpacks", true},
		{"POST", "/api/library/agentpacks", true},
		{"PATCH", "/api/library/agentpacks/pack-id", true},
		{"GET", "/api/library/agentpacks/pack-id/revisions/rev/restore-preview", true},
		{"POST", "/api/library/agentpacks/pack-id/revisions/rev/restore", true},
		{"POST", "/api/library/packages", true},
		{"DELETE", "/api/library/packages/package-id", true},
		{"DELETE", "/api/library/agentpacks/pack-id", true},
		{"POST", "/api/library/draft-state", true},
		{"POST", "/api/library/drafts", false},
		{"GET", "/api/library/agentpacks/../revisions/rev/restore-preview", false},
		{"GET", "/api/library/agentpacks/pack-id/revisions/rev/restore", false},
		{"POST", "/api/library/agentpacks/pack-id/revisions/rev/restore/extra", false},
		{"GET", "/api/library/bindings", false},
	} {
		if got := peerRoute(test.method, test.path); got != test.want {
			t.Errorf("%s %s allowed=%v", test.method, test.path, got)
		}
	}
}
