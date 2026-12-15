package network

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"net"
	"net/http"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"strconv"
	"strings"
	"sync"
	"time"
	"unicode/utf8"

	"github.com/charmbracelet/x/ansi"
	"github.com/olegpustovit/agentpack/internal/acp"
	"github.com/olegpustovit/agentpack/internal/obs"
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

// shortcut: tail.json trails the live buffer by up to appLogSaveEvery, so a killed worker loses at most that much
// of its last output; the gateway reads the file only after the worker is gone.
const appLogSaveEvery = 5 * time.Second

type appLog struct {
	mu       sync.Mutex
	saving   sync.Mutex // orders snapshots, so an older one never replaces a newer file
	text     bytes.Buffer
	offset   int64
	changed  chan struct{}
	ended    bool
	lastSave time.Time
	file     string
}

func (l *appLog) append(text string) {
	if text == "" {
		return
	}
	l.mu.Lock()
	l.text.WriteString(text)
	if l.text.Len() > appLogLimit {
		cut := l.text.Len() - appLogLimit
		for !utf8.RuneStart(l.text.Bytes()[cut]) {
			cut++
		}
		l.text.Next(cut)
		l.offset += int64(cut)
	}
	close(l.changed)
	l.changed = make(chan struct{})
	due := time.Since(l.lastSave) >= appLogSaveEvery
	if due {
		l.lastSave = time.Now()
	}
	l.mu.Unlock()
	if due {
		_ = l.save() // finish reports a failing write
	}
}

// save writes the tail outside the buffer lock, so output and live readers never wait on the disk.
func (l *appLog) save() error {
	l.saving.Lock()
	defer l.saving.Unlock()
	l.mu.Lock()
	text, truncated := l.text.String(), l.offset != 0
	l.mu.Unlock()
	data, err := json.Marshal(logTail(text, truncated, appLogLimit))
	if err != nil {
		return err
	}
	return paths.WriteAtomic(l.file, data, 0600)
}

func (l *appLog) finish() error {
	err := l.save()
	l.mu.Lock()
	defer l.mu.Unlock()
	l.ended = true
	close(l.changed)
	return err
}

func (l *appLog) serve(w http.ResponseWriter, r *http.Request) {
	limit, _ := strconv.Atoi(r.URL.Query().Get("max_bytes"))
	if r.URL.Query().Get("follow") != "1" {
		l.mu.Lock()
		tail := logTail(l.text.String(), l.offset != 0, limit)
		l.mu.Unlock()
		WriteJSON(w, tail)
		return
	}
	serveAppLogStream(w, r, func(after int64) (string, int64, bool, <-chan struct{}) {
		l.mu.Lock()
		defer l.mu.Unlock()
		text := l.text.Bytes()
		end := l.offset + int64(len(text))
		start := max(l.offset, after)
		if after < 0 {
			start = max(start, end-AppLogReadLimit)
		}
		for start < end && !utf8.RuneStart(text[start-l.offset]) {
			start++
		}
		return string(text[start-l.offset:]), end, l.ended, l.changed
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
			controller := http.NewResponseController(w)
			_ = controller.SetWriteDeadline(time.Now().Add(5 * time.Second))
			msg := sse.Message{Type: line}
			msg.AppendData(text)
			if stream.Send(&msg) != nil || stream.Flush() != nil {
				return
			}
			_ = controller.SetWriteDeadline(time.Time{})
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
	parser  *ansi.Parser
	printed strings.Builder
	byFirst map[byte][]string
	pending string
}

func newAppRedactor(secrets map[string]string) *appRedactor {
	f := &appRedactor{byFirst: make(map[byte][]string), parser: ansi.NewParser()}
	f.parser.SetDataSize(1)
	f.parser.SetHandler(ansi.Handler{Print: func(r rune) {
		if r >= 32 && (r < 127 || r >= 160) {
			f.printed.WriteRune(r)
		}
	}, Execute: func(b byte) {
		if b == '\n' {
			f.printed.WriteByte(b)
		}
	}})
	for name, value := range secrets {
		if strings.HasPrefix(name, "GIT_CONFIG_") {
			var ok bool
			value, ok = strings.CutPrefix(value, "Authorization: Basic ")
			if !ok {
				continue
			}
		}
		value = acp.StripControls(value)
		if value != "" {
			f.byFirst[value[0]] = append(f.byFirst[value[0]], value)
		}
	}
	return f
}

func (f *appRedactor) filter(text string, end bool) string {
	for i := range len(text) {
		f.parser.Advance(text[i])
	}
	text = f.pending + f.printed.String()
	f.printed.Reset()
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

func pruneAppTails(root string) error {
	entries, err := os.ReadDir(root)
	if err != nil {
		return err
	}
	type tail struct {
		dir   string
		saved time.Time
	}
	var completed []tail
	for _, entry := range entries {
		if !entry.IsDir() || !ValidSessionID(entry.Name()) {
			continue
		}
		dir := filepath.Join(root, entry.Name())
		if _, err := os.Lstat(filepath.Join(dir, "worker.json")); !os.IsNotExist(err) {
			continue
		}
		if info, err := os.Lstat(filepath.Join(dir, "tail.json")); err == nil && info.Mode().IsRegular() {
			completed = append(completed, tail{dir, info.ModTime()})
		}
	}
	if len(completed) <= 128 {
		return nil
	}
	slices.SortFunc(completed, func(a, b tail) int { return a.saved.Compare(b.saved) })
	for _, log := range completed[:len(completed)-128] {
		if err := os.Remove(filepath.Join(log.dir, "tail.json")); err != nil && !os.IsNotExist(err) {
			return err
		}
		// Leave process identity in place while recovery may still need it.
		_ = os.Remove(filepath.Join(log.dir, "ports.json"))
		_ = os.Remove(log.dir)
	}
	return nil
}

// Collect diagnostics while the app process group still holds its sockets.
func (l *appLog) recordListeningPorts(ctx context.Context, pid int) {
	// shortcut: the platform's lsof provides process-group socket ownership when available.
	program, err := paths.LookPathForBackground("lsof")
	if err != nil {
		return
	}
	probe, cancel := context.WithTimeout(ctx, 750*time.Millisecond)
	defer cancel()
	output, err := exec.CommandContext(probe, program, "-nP", "-a", "-g", strconv.Itoa(pid), "-iTCP", "-sTCP:LISTEN", "-Fn").Output()
	if err != nil {
		return
	}
	var ports []int
	for line := range strings.SplitSeq(string(output), "\n") {
		if !strings.HasPrefix(line, "n") {
			continue
		}
		_, raw, err := net.SplitHostPort(line[1:])
		if err != nil {
			continue
		}
		if port, err := strconv.Atoi(raw); err == nil {
			ports = append(ports, port)
		}
	}
	slices.Sort(ports)
	data, _ := json.Marshal(slices.Compact(ports))
	if err := paths.WriteAtomic(filepath.Join(filepath.Dir(l.file), "ports.json"), data, 0600); err != nil {
		obs.From(ctx).Fail(errors.New("save app listening ports"))
	}
}

func ReadAppListeningPorts(home, run string) []int {
	if !ValidSessionID(run) {
		return nil
	}
	data, err := os.ReadFile(filepath.Join(appWorkerRoot(home), run, "ports.json"))
	if err != nil {
		return nil
	}
	var ports []int
	if json.Unmarshal(data, &ports) != nil {
		return nil
	}
	return ports
}
