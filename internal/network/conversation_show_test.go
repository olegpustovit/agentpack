package network

import (
	"bytes"
	"net/http"
	"net/http/httptest"
	"os"
	"strings"
	"testing"

	"github.com/olegpustovit/agentpack/internal/acp"
)

func TestValidRichHTML(t *testing.T) {
	for _, tc := range []struct {
		data []byte
		want bool
	}{
		{nil, false},
		{[]byte("x"), true},
		{[]byte{0xff}, false},
		{bytes.Repeat([]byte("é"), 512<<9), true},
		{bytes.Repeat([]byte("x"), (512<<10)+1), false},
	} {
		if got := ValidRichHTML(tc.data); got != tc.want {
			t.Errorf("valid HTML of %d bytes = %t, want %t", len(tc.data), got, tc.want)
		}
	}
}

func TestReceiveShowVerifiesHTMLInTheCallingSession(t *testing.T) {
	log := acp.NewEventLog(0)
	worker := &WorkerHTTP{SessionDir: t.TempDir(), Conversation: NewConversationSession(log, nil)}
	store := func(dir string, data []byte) string {
		t.Helper()
		sha, err := StoreSessionBlob(dir, data)
		if err != nil {
			t.Fatal(err)
		}
		return sha
	}
	sha := store(worker.SessionDir, []byte("<!doctype html><p>Results</p>"))
	foreign := store(t.TempDir(), []byte("<p>Other chat</p>"))
	invalid := store(worker.SessionDir, []byte{0xff})
	oversized := store(worker.SessionDir, bytes.Repeat([]byte("x"), (512<<10)+1))
	corrupt := store(worker.SessionDir, []byte("<p>Before</p>"))
	if err := os.WriteFile(BlobPath(worker.SessionDir, corrupt), []byte("<p>After</p>"), 0600); err != nil {
		t.Fatal(err)
	}
	for _, tc := range []struct {
		name   string
		blob   string
		title  string
		height int
	}{
		{"foreign", "sha256:" + foreign, "Results", 320},
		{"corrupt", "sha256:" + corrupt, "Results", 320},
		{"invalid UTF-8", "sha256:" + invalid, "Results", 320},
		{"too large", "sha256:" + oversized, "Results", 320},
		{"missing prefix", sha, "Results", 320},
		{"bad hash", "sha256:bad", "Results", 320},
		{"different title", "sha256:" + sha, "Wrong", 320},
		{"bad height", "sha256:" + sha, "Results", 2001},
	} {
		t.Run(tc.name, func(t *testing.T) {
			block := RichBlock{Title: "Results", HTML: &RichHTML{Blob: tc.blob, Title: tc.title, Height: tc.height}}
			res := httptest.NewRecorder()
			worker.receiveShow(res, httptest.NewRequest(http.MethodPost, "/conversation/show", bytes.NewReader(MustRawJSON(block))))
			if res.Code != http.StatusBadRequest || len(log.Snapshot()) != 0 {
				t.Fatalf("bad card returned %d and logged %d events", res.Code, len(log.Snapshot()))
			}
		})
	}
	block := RichBlock{Title: " Results", HTML: &RichHTML{Blob: "sha256:" + strings.ToUpper(sha), Title: "Results ", Height: 320}}
	res := httptest.NewRecorder()
	worker.receiveShow(res, httptest.NewRequest(http.MethodPost, "/conversation/show", bytes.NewReader(MustRawJSON(block))))
	canonical := RichBlock{Title: "Results", HTML: &RichHTML{Blob: "sha256:" + sha, Title: "Results", Height: 320}}
	if entries := log.Snapshot(); res.Code != http.StatusOK || len(entries) != 1 || !bytes.Equal(entries[0].Payload, MustRawJSON(canonical)) {
		t.Fatalf("expected a canonical card, status %d, entries %+v", res.Code, entries)
	}
}
