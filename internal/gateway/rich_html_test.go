package gateway

import (
	"context"
	"net/http"
	"net/http/httptest"
	"os"
	"strings"
	"testing"

	"github.com/olegpustovit/agentpack/internal/network"
)

func TestRichHTMLBootstrapPlacement(t *testing.T) {
	for _, tt := range []struct{ name, before, after string }{
		{"real head", "\ufeff<!DOCTYPE html><!-- <head> --><HTML><HEAD data-x='>'>", "<script>run()</script></HEAD>"},
		{"raw text", "<!doctype html><html>", "<script>const text = '<head>';</script><head></head>"},
		{"template", "<!doctype html><!-- preamble -->", "<template><head><script>run()</script></head></template>"},
		{"implicit head in quirks mode", "<!-- no doctype -->", "<body><p>Text</p>"},
		{"implicit head before text", "<!doctype html>", "Text"},
		{"unclosed comment", "<!doctype html>", "<!-- <head>"},
	} {
		t.Run(tt.name, func(t *testing.T) {
			w := httptest.NewRecorder()
			writeRichHTML(w, []byte(tt.before+tt.after))
			want := tt.before + "<script>" + richHTMLBootstrap + "</script>" + tt.after
			if w.Body.String() != want {
				t.Fatal("bootstrap insertion changed the document or used the wrong offset")
			}
		})
	}
}

func TestGatewayRichHTMLBlob(t *testing.T) {
	g, origin := identityGateway(t, t.TempDir(), nil)
	g.options.Library.Store = replicaStore(t)
	if err := g.options.Library.Store.EnrollPeer("mesh-peer"); err != nil {
		t.Fatal(err)
	}
	testBrowserSession(t, g.auth, testBrowserEmail, "html-viewer")
	const id = "session-rich-html"
	dir, err := sessionBlobDir(g.options.Home, id)
	if err != nil {
		t.Fatal(err)
	}
	authorHTML := "<!doctype html><head><script>window.ready = true</script></head><body>Hi</body>"
	sha, err := network.StoreSessionBlob(dir, []byte(authorHTML))
	if err != nil {
		t.Fatal(err)
	}
	serve := func(sha, query, caller string) *httptest.ResponseRecorder {
		r := httptest.NewRequest("GET", origin.String()+"/api/sessions/"+id+"/blobs/"+sha+query, nil)
		switch caller {
		case "browser":
			r.AddCookie(&http.Cookie{Name: "agentpack_session", Value: "html-viewer"})
		case "cli", "mesh-peer":
			r.Header.Set("Authorization", "Bearer "+g.local.Secret)
			if caller == "mesh-peer" {
				ctx := context.WithValue(r.Context(), replicaPeerKey{}, caller)
				r = r.WithContext(withCaller(ctx, callerPeer))
			}
		}
		w := httptest.NewRecorder()
		g.Handler().ServeHTTP(w, r)
		return w
	}
	if w := serve(sha, "?view=html", "anonymous"); w.Code != http.StatusUnauthorized {
		t.Fatalf("anonymous HTML request: %d", w.Code)
	}
	// The node hint must not send the browser through the generic raw peer proxy before its row replicates.
	w := serve(sha, "?view=html&node=mesh-peer", "browser")
	if w.Code != http.StatusOK || !strings.Contains(w.Body.String(), "<script>"+richHTMLBootstrap+"</script><script>window.ready") {
		t.Fatalf("browser HTML request: %d %q", w.Code, w.Body.String())
	}
	for key, want := range map[string]string{
		"Content-Type": "text/html; charset=utf-8", "Content-Disposition": "inline",
		"Cache-Control": "no-store", "X-Content-Type-Options": "nosniff", "Referrer-Policy": "no-referrer",
	} {
		if got := w.Header().Get(key); got != want {
			t.Errorf("%s = %q, want %q", key, got, want)
		}
	}
	csp := strings.Split(w.Header().Get("Content-Security-Policy"), "; ")
	wantCSP := "sandbox allow-scripts; default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data: blob:; font-src data: blob:; connect-src 'none'; base-uri 'none'; form-action 'none'; frame-ancestors 'self'"
	if strings.Join(csp, "; ") != wantCSP {
		t.Errorf("HTML CSP = %q", csp)
	}
	for _, tt := range []struct{ caller, query string }{{"browser", ""}, {"cli", "?view=html"}, {"mesh-peer", "?view=html"}} {
		t.Run(tt.caller+" raw", func(t *testing.T) {
			w := serve(sha, tt.query, tt.caller)
			if w.Code != http.StatusOK || w.Body.String() != authorHTML || w.Header().Get("Content-Security-Policy") != "sandbox" || w.Header().Get("Content-Disposition") != "attachment" {
				t.Fatalf("raw request: %d %v %q", w.Code, w.Header(), w.Body.String())
			}
		})
	}
	invalid, err := network.StoreSessionBlob(dir, []byte{0xff})
	if err != nil {
		t.Fatal(err)
	}
	if w := serve(invalid, "?view=html", "browser"); w.Code != http.StatusUnsupportedMediaType {
		t.Fatalf("HTML representation of invalid UTF-8: %d", w.Code)
	}
	if err := os.WriteFile(network.BlobPath(dir, sha), []byte("<p>Corrupt</p>"), 0600); err != nil {
		t.Fatal(err)
	}
	if w := serve(sha, "?view=html", "browser"); w.Code != http.StatusConflict {
		t.Fatalf("HTML representation of corrupt blob: %d", w.Code)
	}
}
