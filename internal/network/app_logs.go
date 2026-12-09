package network

import (
	"encoding/json"
	"fmt"
	"net/http"
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"sync"
	"time"
	"unicode/utf8"

	"github.com/olegpustovit/agentpack/internal/acp"
	"github.com/olegpustovit/agentpack/internal/paths"
	"github.com/tmaxmax/go-sse"
)

const appLogLimit = 256 << 10
const AppLogReadLimit = 32 << 10

type AppLogTail struct {
	RunID     string `json:"run_id,omitempty"`
	Text      string `json:"text"`
	Truncated bool   `json:"truncated"`
}

type appLog struct {
	mu       sync.Mutex
	text     string
	offset   int64
	changed  chan struct{}
	ended    bool
	lastSave time.Time
	file     string
	writeErr error
}

func (l *appLog) append(text string) {
	if text == "" {
		return
	}
	l.mu.Lock()
	defer l.mu.Unlock()
	l.text += text
	if len(l.text) > appLogLimit {
		cut := len(l.text) - appLogLimit
		for !utf8.RuneStart(l.text[cut]) {
			cut++
		}
		l.text = strings.Clone(l.text[cut:])
		l.offset += int64(cut)
	}
	close(l.changed)
	l.changed = make(chan struct{})
	if time.Since(l.lastSave) >= 250*time.Millisecond {
		l.save()
	}
}

func (l *appLog) save() {
	data, _ := json.Marshal(logTail(l.text, l.offset != 0, appLogLimit))
	l.writeErr = paths.WriteAtomic(l.file, data, 0600)
	l.lastSave = time.Now()
}

func (l *appLog) finish() error {
	l.mu.Lock()
	defer l.mu.Unlock()
	l.save()
	l.ended = true
	close(l.changed)
	return l.writeErr
}

func (l *appLog) serve(w http.ResponseWriter, r *http.Request) {
	limit, _ := strconv.Atoi(r.URL.Query().Get("max_bytes"))
	if r.URL.Query().Get("follow") != "1" {
		l.mu.Lock()
		tail := logTail(l.text, l.offset != 0, limit)
		l.mu.Unlock()
		WriteJSON(w, tail)
		return
	}
	serveAppLogStream(w, r, func(after int64) (string, int64, bool, <-chan struct{}) {
		l.mu.Lock()
		defer l.mu.Unlock()
		end := l.offset + int64(len(l.text))
		start := max(l.offset, after)
		if after < 0 {
			start = max(start, end-AppLogReadLimit)
		}
		for start < end && !utf8.RuneStart(l.text[start-l.offset]) {
			start++
		}
		return l.text[start-l.offset:], end, l.ended, l.changed
	})
}

func serveAppLogStream(w http.ResponseWriter, r *http.Request, next func(int64) (string, int64, bool, <-chan struct{})) {
	w.Header().Set("Content-Type", "text/event-stream")
	w.Header().Set("Cache-Control", "no-store")
	stream, err := sse.Upgrade(w, r)
	if err != nil {
		return
	}
	if err := stream.Flush(); err != nil {
		return
	}
	line := sse.Type("line")
	for after := int64(-1); ; {
		text, end, done, changed := next(after)
		after = end
		if text != "" {
			msg := sse.Message{Type: line}
			msg.AppendData(text)
			if stream.Send(&msg) != nil || stream.Flush() != nil {
				return
			}
		}
		if done {
			return
		}
		select {
		case <-r.Context().Done():
			return
		case <-changed:
		}
	}
}

func ReadAppLog(home, run string, limit int) (AppLogTail, error) {
	tail := AppLogTail{RunID: run, Truncated: true}
	if !ValidSessionID(run) {
		return tail, fmt.Errorf("invalid app run ID")
	}
	data, err := os.ReadFile(filepath.Join(appWorkerRoot(home), run, "tail.json"))
	if os.IsNotExist(err) {
		return tail, nil
	}
	if err != nil {
		return tail, err
	}
	if err := json.Unmarshal(data, &tail); err != nil {
		return tail, err
	}
	tail = logTail(tail.Text, tail.Truncated, limit)
	tail.RunID = run
	return tail, nil
}

func ServeCompletedAppLog(w http.ResponseWriter, r *http.Request, tail AppLogTail) {
	serveAppLogStream(w, r, func(int64) (string, int64, bool, <-chan struct{}) { return tail.Text, 0, true, nil })
}

func logTail(text string, truncated bool, limit int) AppLogTail {
	if limit <= 0 {
		limit = AppLogReadLimit
	}
	cut := max(0, len(text)-limit)
	for cut < len(text) && !utf8.RuneStart(text[cut]) {
		cut++
	}
	return AppLogTail{Text: text[cut:], Truncated: truncated || cut != 0}
}

// The pending suffix may complete a secret on the next PTY read. Only redacted output enters the tail.
type appRedactor struct {
	byFirst map[byte][]string
	pending string
}

func newAppRedactor(secrets map[string]string) *appRedactor {
	f := &appRedactor{byFirst: make(map[byte][]string)}
	for _, value := range secrets {
		value = acp.StripControls(value)
		if value != "" {
			f.byFirst[value[0]] = append(f.byFirst[value[0]], value)
		}
	}
	return f
}

func (f *appRedactor) filter(text string, end bool) string {
	text = f.pending + acp.StripControls(text)
	f.pending = ""
	var safe strings.Builder
	for len(text) != 0 {
		longest, partial := 0, false
		for _, secret := range f.byFirst[text[0]] {
			if strings.HasPrefix(text, secret) {
				longest = max(longest, len(secret))
			}
			if len(text) < len(secret) && strings.HasPrefix(secret, text) {
				partial = true
			}
		}
		if partial && !end {
			f.pending = text
			break
		}
		if longest != 0 {
			safe.WriteString("[redacted]")
			text = text[longest:]
			continue
		}
		safe.WriteByte(text[0])
		text = text[1:]
	}
	return safe.String()
}
