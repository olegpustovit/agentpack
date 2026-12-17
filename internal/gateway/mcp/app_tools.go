package mcp

import (
	"context"
	_ "embed"
	"encoding/json"
	"errors"
	"net/http"
	"net/url"
	"path/filepath"
	"strconv"
	"time"

	"github.com/google/jsonschema-go/jsonschema"
	"github.com/modelcontextprotocol/go-sdk/mcp"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/paths"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state"
)

//go:embed app_tools.json
var appToolSchema []byte

const projectAppsAPI = "/api/projects/apps"

const appInstructions = "For browser work, use list_apps to find the app, define_app if it is missing, start_app in the target checkout or worktree, and read_app_logs to diagnose failures. Use the URL and checkout returned by start_app. Never start unmanaged dev servers from the shell."

type appToolInput struct {
	Directory string          `json:"directory"`
	Node      string          `json:"node"`
	Name      string          `json:"name"`
	App       json.RawMessage `json:"app"`
	Entry     json.RawMessage `json:"entry"`
	Restart   bool            `json:"restart,omitempty"`
	RequestID string          `json:"request_id,omitempty"`
	MaxBytes  int             `json:"max_bytes"`
}

type appStartResult struct {
	Directory      string `json:"directory,omitempty"`
	RunID          string `json:"run_id,omitempty"`
	State          string `json:"state"`
	URL            string `json:"url,omitempty"`
	ExitCode       *int   `json:"exit_code,omitempty"`
	ErrorCode      string `json:"error_code,omitempty"`
	TraceID        string `json:"trace_id,omitempty"`
	LogTail        string `json:"log_tail,omitempty"`
	Truncated      *bool  `json:"truncated,omitempty"`
	ListeningPorts *[]int `json:"listening_ports,omitempty"`
}

func isAppTool(name string) bool {
	switch name {
	case "list_apps", "define_app", "set_project_env", "start_app", "stop_app", "read_app_logs":
		return true
	}
	return false
}

func (m *Server) isAppOwner(ctx context.Context) bool {
	actor, _ := session.ActorFrom(ctx)
	if actor.Incarnation == "" {
		return false
	}
	var owner bool
	if err := m.store.Reader.QueryRowContext(ctx, "SELECT EXISTS (SELECT 1 FROM users WHERE email=? AND incarnation=? AND role='owner' AND disabled=0)", actor.User, actor.Incarnation).Scan(&owner); err != nil {
		obs.From(ctx).Fail(err)
	}
	return owner
}

func (m *Server) appTools(server *mcp.Server, cat *catalog) {
	var tools []struct {
		Name        string             `json:"name"`
		Description string             `json:"description"`
		InputSchema *jsonschema.Schema `json:"inputSchema"`
	}
	if err := json.Unmarshal(appToolSchema, &tools); err != nil {
		panic(err)
	}
	for _, tool := range tools {
		schema, err := tool.InputSchema.Resolve(nil)
		if err != nil {
			panic(err)
		}
		hints := mutating
		if tool.Name == "list_apps" || tool.Name == "read_app_logs" {
			hints = readOnly
		}
		addTool(m, server, cat, tool.Name, tool.Description, hints, func(ctx context.Context, _ *mcp.CallToolRequest, in map[string]any) (*mcp.CallToolResult, map[string]any, error) {
			if err := schema.Validate(in); err != nil {
				return nil, nil, errors.New("Invalid app tool arguments")
			}
			if !m.isAppOwner(ctx) {
				return nil, nil, errors.New("Project apps unavailable")
			}
			data, err := json.Marshal(in)
			if err != nil {
				return nil, nil, err
			}
			var input appToolInput
			if err := json.Unmarshal(data, &input); err != nil {
				return nil, nil, err
			}
			out, err := m.callAppTool(ctx, tool.Name, input)
			if err != nil {
				obs.From(ctx).Fail(errors.New("project app tool failed"))
			}
			return nil, out, err
		}, tool.InputSchema)
	}
}

func (m *Server) appTarget(ctx context.Context, in *appToolInput) error {
	actor, _ := session.ActorFrom(ctx)
	if actor.Chat == "" {
		if in.Directory == "" {
			return errors.New("Supply the checkout directory")
		}
		return nil
	}
	chat, err := session.StoredSession(ctx, m.store.Reader, actor.Chat)
	if err != nil {
		return errors.New("Chat checkout unavailable")
	}
	node, err := m.store.NodeID(ctx)
	if err != nil {
		return errors.New("Chat machine unavailable")
	}
	remote := in.Node != "" && in.Node != node
	if in.Directory == "" {
		if remote {
			return errors.New("Supply the checkout directory on the selected machine")
		}
		in.Directory = chat.Directory
	}
	if !remote {
		in.Node = ""
		target, err := filepath.EvalSymlinks(in.Directory)
		if err != nil {
			return errors.New("Checkout unavailable")
		}
		from, _ := filepath.EvalSymlinks(chat.Directory)
		targetCheckout, _ := paths.CheckoutDefinition(target)
		fromCheckout, _ := paths.CheckoutDefinition(from)
		if target == from || targetCheckout != "" && targetCheckout == fromCheckout {
			return nil
		}
		git, _ := paths.LookPathForBackground("git")
		if key := network.ProjectKey(ctx, git, node, from); key != "" && key == network.ProjectKey(ctx, git, node, target) {
			return nil
		}
	}
	defaults, err := state.ReadAgentDefaults(ctx, m.store.Reader)
	if err != nil {
		return errors.New("Remote command policy unavailable")
	}
	if !defaults.RemoteCommands {
		return errors.New("Commands outside the chat checkout are off")
	}
	return nil
}

func (m *Server) callAppTool(ctx context.Context, name string, in appToolInput) (map[string]any, error) {
	if err := m.appTarget(ctx, &in); err != nil {
		return nil, err
	}
	base := projectAppsAPI + "/" + url.PathEscape(in.Name)
	query := url.Values{"directory": {in.Directory}}
	body := map[string]any{"directory": in.Directory}
	switch name {
	case "list_apps":
		out, err := callAPI[map[string]any](ctx, m, in.Node, "GET", projectAppsAPI+"?"+query.Encode(), nil)
		if entries, ok := out["env"].([]any); ok {
			for _, entry := range entries {
				if env, ok := entry.(map[string]any); ok {
					delete(env, "value")
				}
			}
		}
		return out, err
	case "define_app":
		body["app"] = in.App
		return callAPI[map[string]any](ctx, m, in.Node, "PUT", base, body)
	case "set_project_env":
		body["entry"] = in.Entry
		return callAPI[map[string]any](ctx, m, in.Node, "PUT", "/api/projects/app-env/"+url.PathEscape(in.Name), body)
	case "stop_app":
		return callAPI[map[string]any](ctx, m, in.Node, "POST", base+"/stop", body)
	case "read_app_logs":
		if in.MaxBytes == 0 {
			in.MaxBytes = 8192
		}
		query.Set("max_bytes", strconv.Itoa(in.MaxBytes))
		return callAPI[map[string]any](ctx, m, in.Node, "GET", base+"/logs?"+query.Encode(), nil)
	case "start_app":
		body["restart"], body["request_id"] = in.Restart, in.RequestID
		out, err := m.waitForApp(ctx, in.Node, base, query, body)
		if err != nil {
			return nil, err
		}
		data, err := json.Marshal(out)
		if err != nil {
			return nil, err
		}
		var result map[string]any
		err = json.Unmarshal(data, &result)
		return result, err
	}
	return nil, errors.New("Unknown app tool")
}

func (m *Server) waitForApp(ctx context.Context, node, base string, query url.Values, body any) (appStartResult, error) {
	wait, cancel := context.WithTimeout(ctx, 2*time.Minute)
	defer cancel()
	a, err := callAPI[appStartResult](wait, m, node, "POST", base+"/start", body)
	if err != nil && (apiStatus(err) != http.StatusConflict || json.Unmarshal([]byte(err.Error()), &a) != nil || a.State != "failed" || a.RunID == "") {
		return a, err
	}
	query.Set("run_id", a.RunID)
	var events <-chan struct{}
	if node == "" {
		var stop func()
		events, stop = m.host.Changes()
		defer stop()
	}
	ticker := time.NewTicker(time.Second)
	defer ticker.Stop()
	for a.State == "preparing" || a.State == "starting" || a.State == "stopping" {
		select {
		case <-wait.Done():
			if ctx.Err() != nil {
				return a, ctx.Err()
			}
			return appStartResult{RunID: a.RunID, State: "starting", Directory: a.Directory}, nil
		case <-ticker.C:
		case <-events:
		}
		next, err := callAPI[appStartResult](wait, m, node, "GET", base+"/instance?"+query.Encode(), nil)
		if err != nil {
			if wait.Err() != nil && ctx.Err() == nil {
				return appStartResult{RunID: a.RunID, State: "starting", Directory: a.Directory}, nil
			}
			return a, err
		}
		a = next
	}
	if a.State == "failed" {
		tail, err := callAPI[network.AppLogTail](ctx, m, node, "GET", base+"/logs?"+query.Encode(), nil)
		if err == nil {
			a.LogTail, a.Truncated = tail.Text, &tail.Truncated
		}
		if a.ListeningPorts == nil {
			ports := []int{}
			a.ListeningPorts = &ports
		}
	}
	return a, nil
}

func appToolActivity(name string, input, out json.RawMessage) (json.RawMessage, json.RawMessage) {
	if !isAppTool(name) {
		return input, out
	}
	var args struct {
		Name string `json:"name"`
	}
	_ = json.Unmarshal(input, &args)
	cleanInput, _ := json.Marshal(args)
	var result struct {
		State    string `json:"state,omitempty"`
		URL      string `json:"url,omitempty"`
		ExitCode *int   `json:"exit_code,omitempty"`
		TraceID  string `json:"trace_id,omitempty"`
		Saved    *bool  `json:"saved,omitempty"`
	}
	if len(out) == 0 {
		return cleanInput, nil
	}
	_ = json.Unmarshal(out, &result)
	cleanResult, _ := json.Marshal(result)
	return cleanInput, cleanResult
}
