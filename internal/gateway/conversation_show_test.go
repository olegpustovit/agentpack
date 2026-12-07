package gateway

import (
	"encoding/base64"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/olegpustovit/agentpack/internal/acp"
	"github.com/olegpustovit/agentpack/internal/network"
)

func showChatFixture(t *testing.T) (*oauthHarness, string, string, *network.ConversationSession) {
	t.Helper()
	h := newOAuthHarness(t)
	token := chatFixture(t, h, "session-a", "")
	directory := filepath.Join(h.gateway.options.Home, "network", "sessions", "session-a")
	conv := network.NewConversationSession(acp.NewEventLog(0), nil)
	worker := &network.WorkerHTTP{SessionDir: directory, Conversation: conv}
	routes := http.NewServeMux()
	worker.RegisterConversation(routes)
	mux := httptest.NewServer(routes)
	t.Cleanup(mux.Close)
	data, _ := json.Marshal(network.WorkerRecord{ID: "session-a", Address: strings.TrimPrefix(mux.URL, "http://"), Secret: strings.Repeat("s", 64)})
	if err := os.WriteFile(filepath.Join(directory, "worker.json"), data, 0600); err != nil {
		t.Fatal(err)
	}
	return h, token, directory, conv
}

func TestShowAddsACardWithItsImageToTheCallingChat(t *testing.T) {
	h, token, directory, conv := showChatFixture(t)
	png := []byte("\x89PNG\r\n\x1a\nscreenshot")
	out, text, failed := structured[struct{ Shown bool }](t, h, token, "show", map[string]any{
		"title":    "Nightly e2e",
		"markdown": "**214** tests",
		"table":    map[string]any{"columns": []string{"Project", "Failed"}, "rows": [][]string{{"chromium", "2"}}},
		"image":    map[string]any{"data": base64.StdEncoding.EncodeToString(png), "mime_type": "image/png"},
	})
	if failed || !out.Shown {
		t.Fatal("show:", text)
	}
	entries := conv.Log.Snapshot()
	if len(entries) != 1 || entries[0].Kind != "rich_block" {
		t.Fatalf("log = %+v", entries)
	}
	var block network.RichBlock
	if err := json.Unmarshal(entries[0].Payload, &block); err != nil {
		t.Fatal(err)
	}
	stored, err := network.ReadSessionBlob(directory, strings.TrimPrefix(block.Image.Blob, "sha256:"))
	if err != nil || string(stored) != string(png) || block.Image.Mime != "image/png" || block.Title != "Nightly e2e" || block.Table.Rows[0][1] != "2" {
		t.Fatalf("card %+v, blob %q %v", block, stored, err)
	}

	// A file the agent names is read on this machine; anything but an image is refused.
	notes := filepath.Join(t.TempDir(), "notes.txt")
	if err := os.WriteFile(notes, []byte("secret"), 0600); err != nil {
		t.Fatal(err)
	}
	if _, text, failed := structured[struct{ Shown bool }](t, h, token, "show", map[string]any{"title": "x", "image_path": notes}); !failed || !strings.Contains(text, "only PNG") {
		t.Fatal("non-image shown:", text)
	}
	for _, bad := range []map[string]any{{"title": ""}, {"title": "empty"}} {
		if _, _, failed := structured[struct{ Shown bool }](t, h, token, "show", bad); !failed {
			t.Fatalf("accepted %v", bad)
		}
	}
	if entries := conv.Log.Snapshot(); len(entries) != 1 {
		t.Fatalf("refused cards were logged: %d", len(entries))
	}
}

func TestShowAddsHTMLByReference(t *testing.T) {
	h, token, directory, conv := showChatFixture(t)
	for _, args := range []map[string]any{
		{"title": "x", "html": "", "markdown": "ok"},
		{"title": "x", "html": strings.Repeat("é", (512<<9)+1)},
		{"title": "x", "html": "<p>x</p>", "height": 81.5},
		{"title": " ", "html": "<p>x</p>"},
	} {
		if _, msg, failed := structured[map[string]bool](t, h, token, "show", args); !failed {
			t.Fatalf("accepted invalid HTML card: %s", msg)
		}
	}
	if _, err := os.Stat(filepath.Join(directory, "blobs")); !os.IsNotExist(err) || len(conv.Log.Snapshot()) != 0 {
		t.Fatalf("invalid card created a blob or event, stat error = %v", err)
	}

	doc := "<!doctype html><title>Results</title><p>東京</p>"
	for _, tc := range []struct {
		name   string
		height int
		want   int
		doc    string
	}{
		{"default", 0, 320, doc + strings.Repeat(" ", (512<<10)-len(doc))},
		{"min", 0, 80, doc},
		{"max", 2001, 2000, doc},
	} {
		t.Run(tc.name, func(t *testing.T) {
			args := map[string]any{"title": "  Results  ", "html": tc.doc}
			if tc.name != "default" {
				args["height"] = tc.height
			}
			before := len(conv.Log.Snapshot())
			out, msg, failed := structured[map[string]bool](t, h, token, "show", args)
			if failed || len(out) != 1 || !out["shown"] {
				t.Fatalf("show result = %v, %s", out, msg)
			}
			entries := conv.Log.Snapshot()
			if len(entries) != before+1 || entries[before].Kind != "rich_block" {
				t.Fatal("expected one rich block event")
			}
			var block network.RichBlock
			if err := json.Unmarshal(entries[before].Payload, &block); err != nil {
				t.Fatal(err)
			}
			if block.Title != "Results" || block.HTML == nil || block.HTML.Title != block.Title || block.HTML.Height != tc.want {
				t.Fatalf("card = %+v, HTML = %+v", block, block.HTML)
			}
			sha, ok := strings.CutPrefix(block.HTML.Blob, "sha256:")
			stored, err := network.ReadSessionBlob(directory, sha)
			if !ok || err != nil || string(stored) != tc.doc {
				t.Fatalf("HTML blob not stored verbatim: %v", err)
			}
		})
	}
}
