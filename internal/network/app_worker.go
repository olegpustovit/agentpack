package network

import (
	"context"
	"crypto/subtle"
	"encoding/base64"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net"
	"net/http"
	"net/url"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strconv"
	"strings"
	"time"

	"github.com/olegpustovit/agentpack/internal/manifest"
	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/paths"
	"github.com/olegpustovit/agentpack/internal/state"
)

const AppEnvironmentPath = "/api/local/app-runs/{run}/env"

type AppLaunch struct {
	RunID       string
	FolderID    string
	CwdID       string
	Checkout    string
	Worktree    string
	Spec        manifest.AppSpec
	Plain       map[string]string
	Secrets     map[string]bool
	SkipPrepare bool
}

func appWorkerRoot(home string) string { return filepath.Join(home, "network", "apps") }

func ReadAppWorker(home, run string) (WorkerRecord, error) {
	if !ValidSessionID(run) {
		return WorkerRecord{}, errors.New("invalid app run ID")
	}
	data, err := os.ReadFile(filepath.Join(appWorkerRoot(home), run, "worker.json"))
	if err != nil {
		return WorkerRecord{}, err
	}
	return ParseWorkerRecord(data, run)
}

func (a AppLaunch) cwd() (string, error) {
	cwd, err := filepath.EvalSymlinks(filepath.Join(a.Checkout, a.Spec.Cwd))
	// Compare resolved paths: a checkout under a symlink (macOS /var) is still inside.
	root, rootErr := filepath.EvalSymlinks(a.Checkout)
	if err != nil || rootErr != nil {
		return "", errors.New("app directory unavailable")
	}
	rel, err := filepath.Rel(root, cwd)
	if err != nil || !filepath.IsLocal(rel) {
		return "", errors.New("app directory escapes its checkout")
	}
	return cwd, nil
}

func (a *AppLaunch) CheckFolders() (string, error) {
	cwd, err := a.cwd()
	if err != nil {
		return "", err
	}
	for _, item := range []struct {
		path string
		id   *string
	}{{a.Checkout, &a.FolderID}, {cwd, &a.CwdID}} {
		id, err := FolderIdentity(item.path)
		if err != nil || (*item.id != "" && !SameFolder(*item.id, id)) {
			return "", errors.New("app checkout or directory changed")
		}
		*item.id = id
	}
	return cwd, nil
}

func runAppWorker(ctx context.Context, home, version string, a AppLaunch, ready func(string) error) (int, error) {
	if !ValidSessionID(a.RunID) || !filepath.IsAbs(a.Checkout) || a.FolderID == "" || a.CwdID == "" {
		return 1, errors.New("invalid app worker launch")
	}
	store, err := state.Open(home)
	if err != nil {
		return 1, err
	}
	defer store.Close()
	row, err := store.LocalAppRun(ctx, a.RunID)
	if err != nil || !row.Active() || row.Directory != a.Checkout {
		return 1, errors.New("app run claim not found")
	}
	spool, err := obs.OpenSpool(home, obs.SpoolOptions{Proc: "worker"})
	if err != nil {
		return 1, err
	}
	defer spool.Close()
	ctx = obs.WithSink(obs.ProcessTrace(ctx), spool, obs.BuildMetadata(version, row.NodeID, "worker"))
	ctx, event := obs.Start(ctx, "app", "run")
	defer event.End()
	event.Set("run_id", a.RunID)
	phase, code := "failed", "worker_start"
	finalized := false
	var exit *int
	defer func() {
		if phase == "failed" {
			event.Fail(errors.New(code))
		}
		if finalized {
			return
		}
		commit, cancel := context.WithTimeout(context.WithoutCancel(ctx), 5*time.Second)
		defer cancel()
		if err := store.SetAppPhase(commit, a.RunID, phase, code, exit); err != nil {
			event.Fail(err)
		}
	}()
	root := appWorkerRoot(home)
	if err := paths.EnsurePrivateDirectory(root); err != nil {
		return 1, err
	}
	dir, err := CreateSessionDirectory(root, a.RunID, false)
	if err != nil {
		return 1, err
	}
	defer func() {
		if err := removeWorkerEndpoint(dir); err != nil {
			event.Fail(err)
		}
		if err := pruneAppTails(root); err != nil {
			event.Fail(err)
		}
	}()
	logs := &appLog{file: filepath.Join(dir, "tail.json"), changed: make(chan struct{})}
	listener, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		return 1, err
	}
	defer listener.Close()
	record := WorkerRecord{ID: a.RunID, PID: os.Getpid(), Address: listener.Addr().String(), Secret: RandomToken()}
	lifetime, stop := context.WithCancel(ctx)
	defer stop()
	finished := make(chan struct{})
	mux := http.NewServeMux()
	mux.HandleFunc("GET /logs", logs.serve)
	mux.HandleFunc("GET /state", func(w http.ResponseWriter, _ *http.Request) { w.WriteHeader(http.StatusNoContent) })
	mux.HandleFunc("POST /stop", func(w http.ResponseWriter, r *http.Request) {
		stop()
		select {
		case <-finished:
			w.WriteHeader(http.StatusNoContent)
		case <-r.Context().Done():
		}
	})
	server := &http.Server{ReadHeaderTimeout: 5 * time.Second, IdleTimeout: time.Minute, Handler: http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if subtle.ConstantTimeCompare([]byte(r.Header.Get("Authorization")), []byte("Bearer "+record.Secret)) != 1 {
			http.NotFound(w, r)
			return
		}
		mux.ServeHTTP(w, r)
	})}
	obs.Go("app.worker_http", func() {
		if err := server.Serve(listener); err != nil && !errors.Is(err, http.ErrServerClosed) {
			event.Fail(errors.New("app worker listener failed"))
			stop()
		}
	})
	defer func() {
		if logs.finish() != nil {
			event.Fail(errors.New("save app log tail"))
		}
		// Publish the terminal phase before releasing Stop and closing the live log stream.
		commit, cancelCommit := context.WithTimeout(context.WithoutCancel(ctx), 5*time.Second)
		if err := store.SetAppPhase(commit, a.RunID, phase, code, exit); err != nil {
			event.Fail(err)
		} else {
			finalized = true
		}
		cancelCommit()
		close(finished)
		drain, cancel := context.WithTimeout(context.Background(), time.Second)
		defer cancel()
		_ = server.Shutdown(drain)
		_ = server.Close()
	}()
	if err := PublishWorkerEndpoint(dir, record); err != nil {
		return 1, err
	}
	started, cancel := context.WithTimeout(lifetime, 20*time.Minute)
	defer cancel()
	if lifetime.Err() != nil {
		phase, code = "stopped", ""
		return 0, nil
	}
	port, release, err := appPort(started, store, a.RunID, int(a.Spec.Port), a.Worktree != "")
	if err != nil {
		code = "port_busy"
		if lifetime.Err() != nil {
			phase, code = "stopped", ""
		}
		logs.append("No app port block is available\n")
		if err := store.SetAppPhase(ctx, a.RunID, phase, code, nil); err != nil {
			return 1, err
		}
		return 0, ready(a.RunID)
	}
	defer release()
	if err := ready(a.RunID); err != nil {
		return 1, err
	}
	secrets, err := appEnvironment(started, home, record, a.Secrets, a.Spec.GitIdentity)
	if err != nil {
		phase, code = appOutcome(lifetime, "secret_unavailable")
		logs.append("App Vault environment unavailable\n")
		return 0, nil
	}
	env := appProcessEnvironment(a, port, secrets)
	if a.Spec.GitIdentity != "" {
		gitEnv, basicAuth := appGitEnvironment(secrets["GH_TOKEN"])
		env = append(env, gitEnv...)
		secrets["git authorization"] = basicAuth
	}
	if !a.SkipPrepare {
		for i, step := range a.Spec.Prepare {
			logs.append(fmt.Sprintf("Preparing (%d/%d)\n", i+1, len(a.Spec.Prepare)))
			code, exit = runAppCommand(started, lifetime, filepath.Join(dir, "child.json"), a, step, env, secrets, logs, nil)
			if code != "" {
				if code == "exit" {
					code = "prepare_exit"
				}
				phase, code = appOutcome(lifetime, code)
				return 0, nil
			}
		}
	}
	if err := store.SetAppPhase(started, a.RunID, "starting", "", nil); err != nil {
		return 1, errors.New("publish app startup")
	}
	logs.append(fmt.Sprintf("Starting on port %d\n", port))
	release()
	code, exit = runAppCommand(started, lifetime, filepath.Join(dir, "child.json"), a, a.Spec.Run, env, secrets, logs, func(ctx context.Context) bool {
		if !appReady(ctx, port, row.URLPath, a.Spec.ReadyPath) {
			return false
		}
		if err := store.SetAppPhase(ctx, a.RunID, "running", "", nil); err != nil {
			return false
		}
		logs.append(fmt.Sprintf("Ready on port %d\n", port))
		return true
	})
	if code == "exit" {
		code = "run_exit"
	}
	phase, code = appOutcome(lifetime, code)
	if phase == "failed" {
		logs.append("App failed: " + code + "\n")
	}
	return 0, nil
}

func appOutcome(lifetime context.Context, code string) (string, string) {
	if lifetime.Err() != nil {
		return "stopped", ""
	}
	return "failed", code
}

func appPort(ctx context.Context, store *state.Store, run string, fixed int, worktree bool) (int, func(), error) {
	if worktree {
		fixed = 0
	}
	for i := 0; i < 64; i++ {
		var listeners []net.Listener
		release := func() {
			for _, l := range listeners {
				_ = l.Close()
			}
			listeners = nil
		}
		base := fixed
		for j := 0; j < 10; j++ {
			port := base + j
			if port != 0 {
				// macOS lets a wildcard bind share a port another process holds on loopback, so check loopback first.
				probe, err := net.Listen("tcp4", net.JoinHostPort("127.0.0.1", strconv.Itoa(port)))
				if err != nil {
					break
				}
				_ = probe.Close()
			}
			listener, err := net.Listen("tcp4", net.JoinHostPort("0.0.0.0", strconv.Itoa(port)))
			if err != nil {
				break
			}
			listeners = append(listeners, listener)
			if base == 0 {
				base = listener.Addr().(*net.TCPAddr).Port
			}
			if base > 65526 {
				break
			}
		}
		if len(listeners) == 10 {
			ok, err := store.ClaimAppPort(ctx, run, base)
			if ok {
				return base, release, nil
			}
			if err != nil {
				release()
				return 0, nil, err
			}
		}
		release()
		if fixed != 0 || ctx.Err() != nil {
			break
		}
	}
	return 0, nil, errors.New("app port block unavailable")
}

func appEnvironment(ctx context.Context, home string, record WorkerRecord, expected map[string]bool, gitIdentity string) (map[string]string, error) {
	if len(expected) == 0 {
		return nil, nil
	}
	node, err := LoadNode(home)
	if err != nil {
		return nil, err
	}
	path := strings.Replace(AppEnvironmentPath, "{run}", record.ID, 1)
	if gitIdentity != "" {
		path += "?" + (url.Values{"git_identity": {gitIdentity}}).Encode()
	}
	res, err := LocalRequest(ctx, WorkerRecord{Address: node.Address, Secret: node.Secret}, http.MethodGet, path, record.Secret, 5*time.Second)
	if err != nil {
		return nil, err
	}
	defer res.Body.Close()
	if res.StatusCode != http.StatusOK {
		return nil, errors.New("app environment request refused")
	}
	var values map[string]string
	if err := json.NewDecoder(io.LimitReader(res.Body, 1<<20)).Decode(&values); err != nil {
		return nil, err
	}
	for name := range values {
		if _, ok := expected[name]; !ok {
			delete(values, name)
		}
	}
	for name, optional := range expected {
		if _, ok := values[name]; !ok && !optional {
			return nil, errors.New("app Vault binding changed")
		}
	}
	return values, nil
}

func appHostEnvironment() []string {
	var env []string
	// Start from the host essentials. Inherited Git or Vault values enter only through explicit bindings.
	for _, key := range []string{"PATH", "HOME", "USER", "LOGNAME", "SHELL", "TMPDIR", "TMP", "TEMP", "LANG", "LC_ALL", "TERM", "SYSTEMROOT", "WINDIR", "COMSPEC", "PATHEXT", "USERPROFILE", "APPDATA", "LOCALAPPDATA", "PROGRAMFILES"} {
		if v, ok := os.LookupEnv(key); ok {
			env = append(env, key+"="+v)
		}
	}
	return env
}

func appProcessEnvironment(a AppLaunch, port int, secrets map[string]string) []string {
	env := appHostEnvironment()
	for _, values := range []map[string]string{a.Plain, a.Spec.Env, secrets} {
		for k, v := range values {
			env = append(env, k+"="+v)
		}
	}
	return append(env, "PORT="+strconv.Itoa(port), "AGENTPACK_WORKTREE="+a.Worktree)
}

func appGitEnvironment(token string) ([]string, string) {
	basic := base64.StdEncoding.EncodeToString([]byte("x-access-token:" + token))
	config := [...][2]string{
		{"credential.https://github.com/.helper", ""},
		{"http.https://github.com/.extraHeader", ""},
		{"http.https://github.com/.extraHeader", "Authorization: Basic " + basic},
		{"url.https://github.com/.insteadOf", "git@github.com:"},
		{"url.https://github.com/.insteadOf", "ssh://git@github.com/"},
		{"url.https://github.com/.insteadOf", "git://github.com/"},
	}
	env := []string{"GIT_CONFIG_COUNT=" + strconv.Itoa(len(config))}
	for i, entry := range config {
		env = append(env, fmt.Sprintf("GIT_CONFIG_KEY_%d=%s", i, entry[0]), fmt.Sprintf("GIT_CONFIG_VALUE_%d=%s", i, entry[1]))
	}
	return env, basic
}

func runAppCommand(started, lifetime context.Context, childFile string, a AppLaunch, script string, env []string, secrets map[string]string, logs *appLog, probe func(context.Context) bool) (string, *int) {
	if started.Err() != nil {
		return "timeout", nil
	}
	cwd, err := a.CheckFolders()
	if err != nil {
		return "checkout_changed", nil
	}
	command := exec.Command("/bin/sh", "-c", script)
	if runtime.GOOS == "windows" {
		command = exec.Command("powershell.exe", "-NoProfile", "-NonInteractive", "-Command", script)
	}
	command.Dir, command.Env = cwd, env
	term, err := startTerminal(command, 24, 80)
	if err != nil {
		return "spawn_failed", nil
	}
	identityErr := rememberAppProcess(childFile, command.Process)
	if identityErr != nil {
		_ = term.terminate(command.Process, true, false)
	}
	readDone, done := make(chan struct{}), make(chan struct{})
	obs.Go("app.read_output", func() {
		defer close(readDone)
		redactor := newAppRedactor(secrets)
		buffer := make([]byte, 16<<10)
		for {
			n, err := term.Read(buffer)
			logs.append(redactor.filter(string(buffer[:n]), err != nil))
			if err != nil {
				return
			}
		}
	})
	obs.Go("app.reap_child", func() {
		waitAppProcess(term, command)
		term.finish(readDone)
		if err := RecoverAppProcess(childFile); err == nil {
			_ = os.Remove(childFile)
		}
		close(done)
	})
	if identityErr != nil {
		<-done
		return "process_identity", nil
	}
	var tick <-chan time.Time
	if probe != nil {
		ticker := time.NewTicker(500 * time.Millisecond)
		defer ticker.Stop()
		tick = ticker.C
	}
	deadline := started.Done()
	for {
		select {
		case <-done:
			exit := command.ProcessState.ExitCode()
			if probe == nil && exit == 0 {
				return "", nil
			}
			return "exit", &exit
		case <-lifetime.Done():
			stopAppProcess(term, command.Process, done)
			return "stopped", nil
		case <-deadline:
			if probe != nil {
				logs.recordListeningPorts(lifetime, command.Process.Pid)
			}
			stopAppProcess(term, command.Process, done)
			return "timeout", nil
		case <-tick:
			probeCtx, cancel := context.WithTimeout(started, time.Second)
			ok := probe(probeCtx)
			cancel()
			if ok {
				tick, deadline = nil, nil
			}
		}
	}
}

func stopAppProcess(term *terminal, process *os.Process, done <-chan struct{}) {
	_ = term.terminate(process, false, false)
	timer := time.NewTimer(5 * time.Second)
	defer timer.Stop()
	select {
	case <-done:
		return
	case <-timer.C:
	}
	_ = term.terminate(process, true, false)
	<-done
}

var appProbeClient = &http.Client{Transport: &http.Transport{DisableKeepAlives: true}, CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse }}

func appReady(ctx context.Context, port int, path, ready string) bool {
	for _, target := range []string{path, ready} {
		if target == "" {
			continue
		}
		req, err := http.NewRequestWithContext(ctx, http.MethodGet, fmt.Sprintf("http://127.0.0.1:%d%s", port, target), nil)
		if err != nil {
			return false
		}
		response, err := appProbeClient.Do(req)
		if err != nil {
			return false
		}
		_ = response.Body.Close()
		if response.StatusCode < 200 || response.StatusCode >= 300 {
			return false
		}
		if ready == path {
			return true
		}
	}
	return true
}
