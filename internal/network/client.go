package network

import (
	"bufio"
	"context"
	"database/sql"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"io/fs"
	"net"
	"net/http"
	"os"
	"os/exec"
	"path/filepath"
	"regexp"
	"runtime"
	"strconv"
	"strings"
	"sync"
	"syscall"
	"time"

	"github.com/gorilla/websocket"

	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/paths"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state"
)

func ReadWorkerRecord(home, id string) (WorkerRecord, error) {
	var record WorkerRecord
	if !ValidSessionID(id) {
		return record, errors.New("invalid session ID")
	}
	data, err := os.ReadFile(filepath.Join(home, "network", "sessions", id, "worker.json"))
	if err != nil {
		return record, err
	}
	return ParseWorkerRecord(data, id)
}

func ParseWorkerRecord(data []byte, id string) (WorkerRecord, error) {
	var record WorkerRecord
	var err error
	if err = json.Unmarshal(data, &record); err != nil {
		return record, err
	}
	host, port, err := net.SplitHostPort(record.Address)
	if err != nil || host != "127.0.0.1" || port == "" || record.ID != id || len(record.Secret) != 64 {
		return WorkerRecord{}, errors.New("invalid worker record")
	}
	return record, nil
}

func WorkerRequest(ctx context.Context, record WorkerRecord, method, path, operationID string, body ...io.Reader) (*http.Response, error) {
	return LocalRequest(ctx, record, method, path, operationID, WorkerRequestTimeout(method, path), body...)
}

// LocalRequest calls a loopback endpoint holding record's secret: a worker, or the gateway's API.
func LocalRequest(ctx context.Context, record WorkerRecord, method, path, operationID string, timeout time.Duration, body ...io.Reader) (*http.Response, error) {
	var reader io.Reader
	if len(body) > 0 {
		reader = body[0]
	}
	request, err := http.NewRequestWithContext(ctx, method, "http://"+record.Address+path, reader)
	if err != nil {
		return nil, err
	}
	request.Header.Set("Authorization", "Bearer "+record.Secret)
	if trace := obs.TraceParent(ctx); trace != "" {
		request.Header.Set("traceparent", trace)
	}
	if operationID != "" {
		request.Header.Set("Idempotency-Key", operationID)
	}
	// Writes get a fresh connection: a reused one that drops would be retried silently and hide an ambiguous result.
	transport := workerTransport
	if method != http.MethodGet {
		transport = &http.Transport{Proxy: nil}
		defer transport.CloseIdleConnections()
	}
	client := http.Client{Timeout: timeout, Transport: transport, CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse }}
	return client.Do(request)
}

// ReportAgentState sends a terminal agent's turn state (working, idle or needs_you) to the worker
// running the session, from the agent's own hooks.
func ReportAgentState(ctx context.Context, home, id, state, agentSessionID string) error {
	record, err := ReadWorkerRecord(home, id)
	if err != nil {
		return err
	}
	body := map[string]string{"state": state}
	if agentSessionID != "" {
		body["agent_session_id"] = agentSessionID
	}
	response, err := WorkerRequest(ctx, record, http.MethodPost, "/agent-state", "", strings.NewReader(string(MustRawJSON(body))))
	if err != nil {
		return err
	}
	defer response.Body.Close()
	if response.StatusCode != http.StatusNoContent {
		return fmt.Errorf("worker refused agent state: %s", response.Status)
	}
	return nil
}

// workerTransport keeps loopback read connections to workers alive, so the 2 s session polls do not reconnect each time.
var workerTransport = &http.Transport{Proxy: nil, MaxIdleConnsPerHost: 2, IdleConnTimeout: 30 * time.Second}

// WorkerStates asks every listed local worker for its live terminal state at once; a worker that does not answer is left out.
func WorkerStates(ctx context.Context, home string, sessions []session.SessionInfo) map[string]session.TerminalState {
	var mu sync.Mutex
	var wg sync.WaitGroup
	states := map[string]session.TerminalState{}
	for _, info := range sessions {
		record, err := ReadWorkerRecord(home, info.ID)
		if err != nil {
			continue
		}
		wg.Go(func() {
			if terminal, err := SessionState(ctx, record); err == nil {
				mu.Lock()
				states[info.ID] = terminal
				mu.Unlock()
			}
		})
	}
	wg.Wait()
	return states
}

func Sessions(ctx context.Context, home string) ([]session.SessionInfo, error) {
	store, err := state.Open(home)
	if err != nil {
		return nil, err
	}
	defer store.Close()
	return SessionsIn(ctx, store.Reader, home)
}

// SessionsIn lists this node's live sessions from an open store; the gateway passes its own.
func SessionsIn(ctx context.Context, db *sql.DB, home string) ([]session.SessionInfo, error) {
	sessions, err := session.QuerySessions(ctx, db, "SELECT "+session.SessionColumns+" FROM sessions WHERE node_id="+state.LocalNodeSQL+" AND ended_at=0 ORDER BY id")
	if err != nil {
		return nil, err
	}
	states := WorkerStates(ctx, home, sessions)
	result := []session.SessionInfo{}
	for _, info := range sessions {
		if terminal, ok := states[info.ID]; ok {
			info.State = terminal
			result = append(result, info)
		}
	}
	return result, nil
}

func StartWorker(ctx context.Context, home, executable string, launch WorkerLaunch) (string, error) {
	if launch.Session.StartedAt.IsZero() {
		launch.Session.StartedAt = time.Now()
	}
	directory := filepath.Join(home, "network")
	if err := paths.EnsurePrivateDirectory(directory); err != nil {
		return "", err
	}
	log, err := os.OpenFile(filepath.Join(directory, "workers.log"), os.O_CREATE|os.O_RDWR|os.O_APPEND, 0600)
	if err != nil {
		return "", err
	}
	defer log.Close()
	command := exec.Command(executable, "session-worker")
	trace := obs.ParseTraceParent(obs.TraceParent(ctx))
	base := os.Environ()
	if launch.App != nil {
		base = append(appHostEnvironment(), "AGENTPACK_HOME="+home)
	}
	command.Env = append(base, "AGENTPACK_TRACE="+trace.ID)
	ConfigureDetached(command)
	// The worker outlives the gateway, so its stderr must be the file itself: a pipe read by this
	// process breaks when the gateway stops and the worker's next log line kills it with SIGPIPE.
	logStart, err := log.Seek(0, io.SeekEnd)
	if err != nil {
		return "", err
	}
	command.Stderr = log
	input, err := command.StdinPipe()
	if err != nil {
		return "", err
	}
	output, err := command.StdoutPipe()
	if err != nil {
		input.Close()
		return "", err
	}
	if err = command.Start(); err != nil {
		input.Close()
		output.Close()
		return "", err
	}
	failed := true
	defer func() {
		if failed {
			if runtime.GOOS == "windows" {
				_ = command.Process.Kill()
			} else {
				_ = command.Process.Signal(syscall.SIGTERM)
			}
			go func() {
				done := make(chan struct{})
				go func() { _ = command.Wait(); close(done) }()
				select {
				case <-done:
				case <-time.After(80 * time.Second):
					_ = command.Process.Kill()
				}
			}()
			return
		}
		go command.Wait()
	}()
	if err = json.NewEncoder(input).Encode(launch); err != nil {
		input.Close()
		return "", err
	}
	input.Close()
	ready := make(chan string, 1)
	go func() {
		scanner := bufio.NewScanner(output)
		scanner.Buffer(make([]byte, 4096), obs.MaxEventBytes*4)
		if scanner.Scan() {
			ready <- scanner.Text()
		} else {
			ready <- ""
		}
		output.Close()
	}()
	timer := time.NewTimer(workerStartupTimeout(launch.Transport))
	defer timer.Stop()
	select {
	case id := <-ready:
		if err := workerStartupError(id); err != nil {
			return "", err
		}
		if launch.App != nil && id == launch.App.RunID {
			failed = false
			return id, nil
		}
		if _, err = ReadWorkerRecord(home, id); err != nil {
			if id == "" {
				// It exited without announcing itself; wait (briefly) for its last words.
				done := make(chan struct{})
				go func() { _ = command.Wait(); close(done) }()
				select {
				case <-done:
				case <-time.After(2 * time.Second):
				}
				// shortcut: the log is shared, so another worker's line written meanwhile could be read instead.
				var stderr workerStderr
				_, _ = io.Copy(&stderr, io.NewSectionReader(log, logStart, 1<<20))
				if reason := stderr.lastLine(); reason != "" {
					return "", errors.New(reason)
				}
			}
			return "", fmt.Errorf("worker did not start; inspect %s: %w", log.Name(), err)
		}
		failed = false
		return id, nil
	case <-ctx.Done():
		return "", ctx.Err()
	case <-timer.C:
		return "", errors.New("worker startup timed out")
	}
}

const workerStartupErrorPrefix = "error "

// WriteWorkerStartupError sends the full error to the gateway on the private readiness pipe.
func WriteWorkerStartupError(w io.Writer, err error) {
	_, _ = fmt.Fprint(w, workerStartupErrorPrefix)
	_ = json.NewEncoder(w).Encode(obs.Redact(err.Error()))
}

func workerStartupError(line string) error {
	if text, found := strings.CutPrefix(line, workerStartupErrorPrefix); found {
		var message string
		if json.Unmarshal([]byte(text), &message) == nil && message != "" {
			return errors.New(message)
		}
	}
	return nil
}

func AttachWorker(ctx context.Context, record WorkerRecord, local bool, since uint64) (*websocket.Conn, error) {
	headers := http.Header{"Authorization": []string{"Bearer " + record.Secret}}
	if local {
		headers.Set("X-Agentpack-Local-Terminal", "1")
	}
	dialer := websocket.Dialer{HandshakeTimeout: 5 * time.Second}
	connection, response, err := dialer.DialContext(ctx, "ws://"+record.Address+"/attach?since="+strconv.FormatUint(since, 10), headers)
	if response != nil && response.Body != nil {
		response.Body.Close()
	}
	return connection, err
}

// StopWorker stops a session's worker. One whose endpoint file is gone has already exited, so
// stopping it again succeeds.
func StopWorker(ctx context.Context, home, id string) error {
	if err := controlWorker(ctx, home, id, "stop", ""); !errors.Is(err, fs.ErrNotExist) {
		return err
	}
	return nil
}

func RestartWorker(ctx context.Context, home, id, operationID string) error {
	if !ValidOperationID(operationID) {
		return errors.New("restart requires a valid operation_id")
	}
	return controlWorker(ctx, home, id, "restart", operationID)
}

// RestartWorkerWhenIdle reloads a chat once nothing would be cut off and a terminal once its agent
// is idle; deferred reports that the session will reload later rather than now.
func RestartWorkerWhenIdle(ctx context.Context, home, id, operationID string) (deferred bool, err error) {
	if !ValidOperationID(operationID) {
		return false, errors.New("restart requires a valid operation_id")
	}
	record, err := ReadWorkerRecord(home, id)
	if err != nil {
		return false, err
	}
	response, err := WorkerRequest(ctx, record, "POST", "/restart?when=idle", operationID)
	if err != nil {
		return false, err
	}
	defer response.Body.Close()
	if response.StatusCode != 200 {
		return false, fmt.Errorf("%w: worker restart returned %s", ErrWorkerControlRejected, response.Status)
	}
	var result struct {
		Deferred bool `json:"deferred"`
	}
	_ = json.NewDecoder(io.LimitReader(response.Body, 4096)).Decode(&result)
	return result.Deferred, nil
}

var ErrWorkerControlRejected = errors.New("worker operation rejected")

func controlWorker(ctx context.Context, home, id, action, operationID string) error {
	record, err := ReadWorkerRecord(home, id)
	if err != nil {
		return err
	}
	return ControlWorkerRecord(ctx, record, action, operationID)
}

func ControlWorkerRecord(ctx context.Context, record WorkerRecord, action, operationID string) error {
	response, err := WorkerRequest(ctx, record, "POST", "/"+action, operationID)
	if err != nil {
		// A worker closes its listener before removing worker.json. A stop retry
		// can still find the old record during that window.
		if action == "stop" && errors.Is(err, syscall.ECONNREFUSED) {
			return nil
		}
		return err
	}
	defer response.Body.Close()
	if response.StatusCode != 200 {
		return fmt.Errorf("%w: worker %s returned %s", ErrWorkerControlRejected, action, response.Status)
	}
	return nil
}

// workerStartupTimeout bounds how long a new worker may take to report ready.
// A chat worker also starts its agent, and the first chat on a machine
// installs the pinned npm adapter, which takes about half a minute; callers
// wait up to two minutes for a start.
func workerStartupTimeout(transport string) time.Duration {
	if transport == "acp" {
		return 100 * time.Second
	}
	return 30 * time.Second
}

// workerStderr keeps the end of a starting worker's stderr; its last line is the reason it stopped.
type workerStderr struct {
	mu   sync.Mutex
	tail []byte
}

func (w *workerStderr) Write(data []byte) (int, error) {
	w.mu.Lock()
	defer w.mu.Unlock()
	w.tail = append(w.tail, data...)
	if len(w.tail) > 4096 {
		w.tail = w.tail[len(w.tail)-4096:]
	}
	return len(data), nil
}

var ansiEscape = regexp.MustCompile(`\x1b\[[0-9;]*[A-Za-z]`)

// lastLine is the final meaningful line, without colour codes or the CLI's "ERROR" heading.
func (w *workerStderr) lastLine() string {
	w.mu.Lock()
	defer w.mu.Unlock()
	lines := strings.Split(ansiEscape.ReplaceAllString(string(w.tail), ""), "\n")
	for i := len(lines) - 1; i >= 0; i-- {
		if line := strings.TrimSpace(lines[i]); line != "" && line != "ERROR" {
			return line
		}
	}
	return ""
}

// WorkerRequestTimeout bounds a CLI or gateway call to a worker endpoint.
func WorkerRequestTimeout(method, path string) time.Duration {
	path, _, _ = strings.Cut(path, "?")
	if method == http.MethodPost && (path == "/stop" || path == "/restart" ||
		strings.HasSuffix(path, "/conversation/prompt") || strings.HasSuffix(path, "/conversation/message") || strings.HasSuffix(path, "/conversation/blobs")) ||
		method == http.MethodGet && strings.Contains(path, "/blobs/") {
		return 2 * time.Minute
	}
	return 2 * time.Second
}
