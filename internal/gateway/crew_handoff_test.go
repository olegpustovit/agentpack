package gateway

import (
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"

	"github.com/olegpustovit/agentpack/internal/gateway/mesh"
	"github.com/olegpustovit/agentpack/internal/state"
)

func TestCrewHandoffRejectsBrowserForwardingAndUncommittedSuccessor(t *testing.T) {
	ctx := t.Context()
	g, origin := identityGateway(t, t.TempDir(), nil)
	if err := g.store.BindNode(ctx, "old-main"); err != nil {
		t.Fatal(err)
	}
	if err := g.store.SetMain(ctx, state.MainState{}, g.options.Home); err != nil {
		t.Fatal(err)
	}
	library := replicaStore(t)
	g.options.Library.Store = library
	if err := g.enrollPeer(ctx, "next-main", false); err != nil {
		t.Fatal(err)
	}
	testBrowserSession(t, g.auth, "member@example.com", "member")
	for _, path := range []string{"/api/sync/main/release", crewHandoffPath} {
		r := httptest.NewRequest(http.MethodPost, origin.String()+path+"?node=next-main", strings.NewReader(`{"epoch":1,"crew_epoch":1}`))
		r.AddCookie(&http.Cookie{Name: "agentpack_session", Value: "member"})
		r.Header.Set("Origin", origin.String())
		w := httptest.NewRecorder()
		g.Handler().ServeHTTP(w, r)
		if w.Code != http.StatusForbidden {
			t.Fatalf("browser forwarded %s: %d %s", path, w.Code, w.Body)
		}
	}
	var peer mesh.Identity
	peer.Node.StableID = "next-main"
	r := httptest.NewRequest(http.MethodPost, crewHandoffPath, strings.NewReader(`{"crew_epoch":1,"crew_main_epoch":2}`))
	w := httptest.NewRecorder()
	g.ServePeer(w, r, nil, peer)
	if w.Code != http.StatusConflict {
		t.Fatalf("uncommitted successor released the writer: %d %s", w.Code, w.Body)
	}
	if _, err := g.store.ClaimCrewAuthority(ctx, 1); err != nil {
		t.Fatalf("incumbent lost authority: %v", err)
	}
}
