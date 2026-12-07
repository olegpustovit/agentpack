package gateway

import (
	"bytes"
	"cmp"
	"context"
	"encoding/json"
	"errors"
	"io"
	"net"
	"net/http"
	"net/http/httptest"
	"path/filepath"
	"strings"
	"time"

	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state"
)

// remoteShellLimit is how long a command for another machine may run: a peer answers when the
// command ends, and the tailnet transport waits five minutes for an answer.
// shortcut: stream the answer's header first to lift this to the 30 minutes of a local command.
const remoteShellLimit = 4 * time.Minute

var errOldExecWorker = errors.New("the chat needs a restart to run sh")
var errChatWorkerUnavailable = errors.New("the chat's worker is unavailable. Restart the chat and try again")

// Headers keep /api/exec's strict JSON contract compatible with older peers.
const (
	execHarnessHeader = "X-Agentpack-Exec-Harness"
	execModeHeader    = "X-Agentpack-Exec-Mode"
)

func (g *Gateway) registerExec(mux routeRegistrar) {
	mux.HandleFunc("POST /api/exec", g.serveExec)
}

// Exec is code mode's sh for chat: on the chat's own machine through its worker, or on in.Node,
// where the chat is asked first and its one row is finished with what the machine answered.
func (g *Gateway) Exec(ctx context.Context, chat string, in network.ExecRequest) (result network.ExecResult, err error) {
	record, err := g.workerRecord(ctx, chat)
	if err != nil {
		if ctx.Err() != nil {
			return result, ctx.Err()
		}
		return result, errChatWorkerUnavailable
	}
	// The worker normally opens the shell row, including permission and hook failures.
	// Log a refusal here only if the shell request never reached that stage.
	handedOff := false
	defer func() {
		if err == nil || handedOff || in.Cell == "" {
			return
		}
		input, _ := json.Marshal(in)
		if finish := g.BeginCellTool(context.WithoutCancel(ctx), chat, network.CellToolStart{Cell: in.Cell, Title: "sh", Input: input}); finish != nil {
			finish(nil, err)
		}
	}()
	local, err := g.nodeID(ctx)
	if err != nil {
		return network.ExecResult{}, err
	}
	if in.Node == "" || in.Node == local {
		handedOff = true
		err = workerExec(ctx, record, "/exec", in, &result)
		return result, err
	}
	defaults, err := state.ReadAgentDefaults(ctx, g.store.Reader)
	if err != nil {
		return result, err
	}
	if !defaults.RemoteCommands {
		return result, errors.New("Commands on other machines are off")
	}
	in.Machine, in.Project = g.nodeLabel(ctx, in.Node), filepath.Base(record.Session.Directory)
	var asked struct {
		Call string `json:"call"`
	}
	handedOff = true
	if err := workerExec(ctx, record, "/exec/ask", in, &asked); err != nil {
		return result, err
	}
	result, err = g.execOn(ctx, in, record.Session)
	finishCellTool(ctx, record, network.ExecFinish{Call: asked.Call, Cell: in.Cell, Result: result.ForLog()}, err)
	return result, err
}

// LogCellScript writes the execute row to the chat's own worker. Only workers without the route
// use legacy cell IDs. A failed write must never make a new cell eligible for guessed ownership.
func (g *Gateway) LogCellScript(ctx context.Context, chat string, in network.CellScriptUpdate) bool {
	ctx, event := obs.Start(context.WithoutCancel(ctx), "gateway.code_cell", "script_row")
	defer event.End()
	event.Set("session_id", chat)
	ctx, cancel := context.WithTimeout(ctx, time.Second)
	defer cancel()
	record, err := g.workerRecord(ctx, chat)
	if err == nil {
		err = workerExec(ctx, record, "/exec/script", in, new(any))
	}
	if err != nil {
		event.Fail(errors.New("could not record script row"))
	}
	return !errors.Is(err, errOldExecWorker)
}

// BeginCellTool logs the start of a catalog tool and returns its best-effort finish function.
func (g *Gateway) BeginCellTool(ctx context.Context, chat string, in network.CellToolStart) func(json.RawMessage, error) {
	ctx, event := obs.Start(ctx, "gateway.code_cell", "start_row")
	defer event.End()
	event.Set("session_id", chat)
	ctx, cancel := context.WithTimeout(ctx, time.Second)
	defer cancel()
	record, err := g.workerRecord(ctx, chat)
	var started struct {
		Call string `json:"call"`
	}
	if err == nil {
		err = workerExec(ctx, record, "/exec/start", in, &started)
	}
	if err != nil || started.Call == "" {
		event.Fail(errors.New("could not start nested tool row"))
		return nil
	}
	return func(out json.RawMessage, err error) {
		finishCellTool(ctx, record, network.ExecFinish{
			Call: started.Call, Cell: in.Cell, Result: network.ExecLogResult{Output: string(out)},
		}, err)
	}
}

func finishCellTool(ctx context.Context, record network.WorkerRecord, finish network.ExecFinish, err error) {
	// Cap the transport body as well as the final row, leaving room for JSON escaping.
	output := finish.Result.Output
	finish.Result.Output = output[max(0, len(output)-network.ExecLoggedOutputLimit):]
	if err != nil {
		reason := err.Error()
		finish.Error = reason[max(0, len(reason)-network.ExecLoggedOutputLimit):]
	}
	// The row ends even when the script's cell was cancelled.
	end, cancel := context.WithTimeout(context.WithoutCancel(ctx), 5*time.Second)
	defer cancel()
	end, event := obs.Start(end, "gateway.code_cell", "finish_row")
	defer event.End()
	event.Set("session_id", record.Session.ID)
	if err := workerExec(end, record, "/exec/done", finish, new(any)); err != nil {
		event.Fail(errors.New("could not finish nested tool row"))
	}
}

// execOn forwards the command to in.Node as POST /api/exec, through the peer routing of other live
// actions; cancelling ctx ends the remote request, which kills the command there.
func (g *Gateway) execOn(ctx context.Context, in network.ExecRequest, chat session.SessionInfo) (network.ExecResult, error) {
	var result network.ExecResult
	body, err := json.Marshal(network.ExecRequest{Cmd: in.Cmd, Cwd: in.Cwd, TimeoutMS: in.TimeoutMS, Project: in.Project, File: in.File})
	if err != nil {
		return result, err
	}
	request, err := http.NewRequestWithContext(ctx, http.MethodPost, "/api/exec", bytes.NewReader(body))
	if err != nil {
		return result, err
	}
	request.Header.Set("Content-Type", "application/json")
	request.Header.Set(execHarnessHeader, chat.Harness)
	request.Header.Set(execModeHeader, chat.Mode)
	response := httptest.NewRecorder()
	g.ServeAPI(response, request, in.Node)
	switch {
	case ctx.Err() != nil:
		return result, ctx.Err()
	case response.Code == http.StatusNotFound:
		return result, errors.New(in.Machine + " needs update")
	case response.Code == http.StatusServiceUnavailable:
		return result, errors.New(in.Machine + " is offline")
	case response.Code != http.StatusOK:
		return result, errors.New(cmp.Or(strings.TrimSpace(response.Body.String()), http.StatusText(response.Code)))
	}
	return result, json.Unmarshal(response.Body.Bytes(), &result)
}

// serveExec runs a command for a chat on another machine. Only a peer's enrolled account reaches
// it: the chat's own machine has the person's answer already, and its worker runs local commands.
// It runs with this gateway's environment and the destination folder's staged hooks.
func (g *Gateway) serveExec(w http.ResponseWriter, r *http.Request) {
	actor, _ := session.ActorFrom(r.Context())
	if actor.Kind != "peer" || !actor.Account {
		http.Error(w, "commands run here only for a chat on another machine", http.StatusForbidden)
		return
	}
	var in network.ExecRequest
	if !network.ReadJSON(w, r, &in) {
		return
	}
	dir, err := g.execDir(r.Context(), in)
	if err != nil {
		http.Error(w, err.Error(), http.StatusConflict)
		return
	}
	if limit := int(remoteShellLimit / time.Millisecond); in.TimeoutMS <= 0 || in.TimeoutMS > limit {
		in.TimeoutMS = limit
	}
	target, err := network.HarnessTarget(cmp.Or(r.Header.Get(execHarnessHeader), actor.Agent, "claude"))
	if err != nil {
		http.Error(w, "unknown harness", http.StatusBadRequest)
		return
	}
	ctx, cancel := context.WithTimeout(r.Context(), remoteShellLimit)
	defer cancel()
	result, err := network.RunRemoteCommand(ctx, dir, target, r.Header.Get(execModeHeader), in)
	if err != nil {
		if event := obs.From(ctx); event != nil {
			event.Fail(errors.New("remote shell request failed"))
		}
		http.Error(w, err.Error(), http.StatusConflict)
		return
	}
	network.WriteJSON(w, result)
}

// execDir is where a command for another machine runs: its cwd, else this machine's recent folder
// named like the chat's own.
func (g *Gateway) execDir(ctx context.Context, in network.ExecRequest) (string, error) {
	if in.Cwd != "" {
		if !filepath.IsAbs(in.Cwd) {
			return "", errors.New("cwd must be an absolute path on this machine")
		}
		return in.Cwd, nil
	}
	recent, err := network.RecentIn(ctx, g.store.Reader)
	if err != nil {
		return "", err
	}
	for _, folder := range recent {
		if in.Project != "" && filepath.Base(folder.Directory) == in.Project {
			return folder.Directory, nil
		}
	}
	return "", errors.New("pass cwd")
}

// workerExec posts body to path of the chat's worker and decodes its answer into out. A worker's
// refusal is the error; one that has no such route is too old for sh.
func workerExec(ctx context.Context, record network.WorkerRecord, path string, body, out any) error {
	data, err := json.Marshal(body)
	if err != nil {
		return err
	}
	request, err := http.NewRequestWithContext(ctx, http.MethodPost, "http://"+record.Address+path, bytes.NewReader(data))
	if err != nil {
		return err
	}
	request.Header.Set("Authorization", "Bearer "+record.Secret)
	request.Header.Set("Content-Type", "application/json")
	request.Header.Set("traceparent", obs.TraceParent(ctx))
	// A command may run for minutes: only ctx ends it.
	client := http.Client{Transport: &http.Transport{Proxy: nil}, CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse }}
	defer client.CloseIdleConnections()
	response, err := client.Do(request)
	if err != nil {
		if ctx.Err() != nil {
			return ctx.Err()
		}
		var op *net.OpError
		if errors.As(err, &op) && op.Op == "dial" {
			return errChatWorkerUnavailable
		}
		return errors.New("the chat's worker stopped responding. The request may have gone through")
	}
	defer response.Body.Close()
	switch response.StatusCode {
	case http.StatusOK:
		return json.NewDecoder(response.Body).Decode(out)
	case http.StatusNotFound:
		return errOldExecWorker
	}
	message, _ := io.ReadAll(io.LimitReader(response.Body, 4<<10))
	if text := strings.TrimSpace(string(message)); text != "" {
		return errors.New(text)
	}
	return errors.New("the chat's worker returned " + response.Status)
}
