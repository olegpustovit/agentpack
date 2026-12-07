package gateway

import (
	"net/http"
	"net/http/httptest"
	"net/url"
	"os"
	"os/exec"
	"path/filepath"
	"sync/atomic"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/session"
)

// Run after building ui/dist: AGENTPACK_HTML_E2E=1 go test ./internal/gateway -run '^TestRichHTMLBrowser$' -v -count=1
func TestRichHTMLBrowser(t *testing.T) {
	if os.Getenv("AGENTPACK_HTML_E2E") != "1" {
		t.Skip("set AGENTPACK_HTML_E2E=1 with Vite build and Playwright browsers installed")
	}
	ui, err := filepath.Abs("../../ui")
	if err != nil {
		t.Fatal(err)
	}
	assets := os.DirFS(filepath.Join(ui, "dist"))
	if uiBuildID(assets) == "" {
		t.Fatal("build ui/dist with Vite before running the browser test")
	}
	doc, err := os.ReadFile(filepath.Join(ui, "tests", "fixtures", "rich-html.html"))
	if err != nil {
		t.Fatal(err)
	}
	g, _ := identityGateway(t, t.TempDir(), nil)
	g.options.Assets = webAssets(assets)
	node, err := g.nodeID(t.Context())
	if err != nil {
		t.Fatal(err)
	}
	cookie := network.RandomToken()
	testBrowserSession(t, g.auth, testBrowserEmail, cookie)
	const id = "session-rich-html-browser"
	owner := session.BrowserActor(testBrowserEmail)
	if err := session.UpsertSession(t.Context(), g.store.DB, session.SessionInfo{
		ID: id, Directory: t.TempDir(), Transport: "acp", Harness: "codex", Mode: "default",
		StartedBy: &owner, ConversationState: "idle", StartedAt: time.Now(), LastUsed: time.Now(),
	}); err != nil {
		t.Fatal(err)
	}
	dir, err := sessionBlobDir(g.options.Home, id)
	if err != nil {
		t.Fatal(err)
	}
	sha, err := network.StoreSessionBlob(dir, doc)
	if err != nil {
		t.Fatal(err)
	}
	log, err := network.NewConversationLog(t.Context(), g.store, id, func(err error) { t.Error(err) }, nil)
	if err != nil {
		t.Fatal(err)
	}
	now := time.Now().UnixMilli()
	log.Append("prompt", now, network.MustRawJSON(map[string]string{"text": "Show the interactive fixture."}))
	block := network.RichBlock{Title: "Interactive forecast", HTML: &network.RichHTML{Blob: "sha256:" + sha, Title: "Interactive forecast", Height: 320}}
	log.Append("rich_block", now+1, network.MustRawJSON(block))
	log.Append("agent_message_chunk", now+2, network.MustRawJSON(map[string]any{"text": map[string]string{"text": "The forecast is ready."}}))
	log.Append("turn_end", now+3, network.MustRawJSON(struct{}{}))
	if err := log.Close(); err != nil {
		t.Fatal(err)
	}

	var probes atomic.Int32
	server := httptest.NewUnstartedServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path == "/wp5-probe" {
			probes.Add(1)
			w.Header().Set("Access-Control-Allow-Origin", "*")
			w.WriteHeader(http.StatusNoContent)
			return
		}
		g.Handler().ServeHTTP(w, r)
	}))
	g.origin = &url.URL{Scheme: "http", Host: server.Listener.Addr().String()}
	server.Start()
	t.Cleanup(server.Close)

	cmd := exec.CommandContext(t.Context(), "node", "tests/rich-html-gateway.mjs")
	cmd.Dir = ui
	cmd.Env = append(os.Environ(), "WP5_ORIGIN="+server.URL, "WP5_HTML_PATH=/api/sessions/"+id+"/blobs/"+sha+"?view=html", "WP5_CHAT_PATH=/sessions/"+url.PathEscape(node)+"/"+id, "WP5_COOKIE="+cookie)
	output, err := cmd.CombinedOutput()
	if err != nil {
		t.Errorf("browser checks: %v\n%s", err, output)
	} else {
		t.Logf("%s", output)
	}
	if count := probes.Load(); count != 0 {
		t.Errorf("sandbox probe reached the gateway %d times", count)
	}
}
