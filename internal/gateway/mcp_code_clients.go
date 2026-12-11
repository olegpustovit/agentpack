package gateway

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"log/slog"
	"net/http"
	"net/url"
	"os"
	"os/exec"
	"path/filepath"
	"regexp"
	"slices"
	"strconv"
	"strings"
	"sync"
	"time"
	"unicode/utf8"

	"github.com/modelcontextprotocol/go-sdk/jsonrpc"
	sdk "github.com/modelcontextprotocol/go-sdk/mcp"
	"github.com/olegpustovit/agentpack/internal/mcp"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state"
)

const (
	codeMCPIdle        = 2 * time.Minute
	codeMCPDiscovery   = 10 * time.Second
	codeMCPMaxTools    = 1024
	codeMCPResultSize  = 1 << 20
	codeMCPErrorSize   = 1024
	codeMCPWireSize    = 2 << 20
	codeMCPCatalogSize = 8 << 20
)

var (
	errCodeMCPUnavailable = errors.New("connected MCP server unavailable")
	errCodeMCPToolFailed  = errors.New("connected MCP tool failed")
	codeMCPNameChars      = regexp.MustCompile(`[^a-zA-Z0-9_]`)
)

type codeMCPKey struct{ chat, server string }

type codeMCPClient struct {
	// Acquisition and eviction are serialized by Gateway.codeMCPMu.
	snapshot   os.FileInfo
	credential string
	users      int
	lastUsed   time.Time
	ctx        context.Context
	cancel     context.CancelFunc
	// Only the first acquirer connects. Closing ready publishes the result.
	ready   chan struct{}
	conn    *sdk.ClientSession
	cleanup func()
	// shortcut: the catalog is refreshed on reconnect; invalidate it on
	// notifications if connected servers start changing tools mid-session.
	tools map[string]*sdk.Tool // qualified name to original tool definition

	secretMu sync.Mutex
	sent     [][]byte // JSON-escaped values that must not be copied out of this connection
	// Staged values used to filter error messages. Published with the connection.
	errorSecrets []string
}

func (c *codeMCPClient) remember(secret mcpBridgeSecret) {
	for _, header := range secret.Headers {
		c.rememberValue(header)
		c.rememberValue(strings.TrimPrefix(header, "Bearer "))
	}
}

func (c *codeMCPClient) rememberValue(value string) {
	if value == "" {
		return
	}
	encoded, _ := json.Marshal(value)
	encoded = encoded[1 : len(encoded)-1]
	c.secretMu.Lock()
	defer c.secretMu.Unlock()
	if !slices.ContainsFunc(c.sent, func(before []byte) bool { return bytes.Equal(before, encoded) }) {
		c.sent = append(c.sent, encoded)
	}
}

// A server can echo an Authorization header in its result or schema. Do not copy
// literal credential values into a cell. The configured MCP origin is trusted.
func (c *codeMCPClient) containsSecret(data []byte) bool {
	c.secretMu.Lock()
	defer c.secretMu.Unlock()
	return slices.ContainsFunc(c.sent, func(secret []byte) bool { return bytes.Contains(data, secret) })
}

func codeMCPBridgePath(home, id string) string {
	return filepath.Join(filepath.Dir(network.ChatToolsTokenPath(home, id)), mcp.CodeServersFile)
}

// codeMCPBindings reads the worker's launch snapshot, with the same mode and
// project login as the harness. A binding is offered only to its owning account.
func (g *Gateway) codeMCPBindings(ctx context.Context) (session.Actor, os.FileInfo, map[string]mcp.CodeServer, error) {
	actor, _ := session.ActorFrom(ctx)
	if !network.ValidSessionID(actor.Chat) || !actor.HasAccount() {
		return actor, nil, nil, nil
	}
	info, err := session.StoredSession(ctx, g.store.Reader, actor.Chat)
	if errors.Is(err, session.ErrSessionNotFound) || err == nil && (!info.EndedAt.IsZero() || !info.Tools || !info.CodeMode || info.StartedBy == nil || info.StartedBy.User != actor.User) {
		return actor, nil, nil, nil
	}
	if err != nil {
		return actor, nil, nil, errCodeMCPUnavailable
	}
	file, err := readWorkerEndpointFile(codeMCPBridgePath(g.options.Home, actor.Chat), 1<<20)
	if info.CrewLink == nil && errors.Is(err, os.ErrNotExist) {
		return actor, nil, nil, nil
	}
	var snapshot os.FileInfo
	var bindings map[string]mcp.CodeServer
	if !errors.Is(err, os.ErrNotExist) {
		if err != nil || json.Unmarshal(file.data, &bindings) != nil {
			return actor, nil, nil, errCodeMCPUnavailable
		}
		snapshot = file.info
	}
	if !g.codeMCPAccount(ctx, actor.User) {
		return actor, nil, nil, nil
	}
	// The same account check runs again at dispatch, including on 401.
	owned := make(map[string]bool)
	for name, binding := range bindings {
		if binding.Command != "" && !filepath.IsAbs(binding.Cwd) {
			binding.Cwd = filepath.Join(info.Directory, binding.Cwd)
			bindings[name] = binding
		}
		if binding.Credential == "" {
			continue
		}
		ok, checked := owned[binding.Credential]
		if !checked {
			credential, err := g.loadMCPCredential(ctx, binding.Credential)
			ok = err == nil && credential.Account == actor.User && (credential.Kind == mcp.CredentialEnv) == (binding.Command != "")
			owned[binding.Credential] = ok
		}
		if !ok {
			delete(bindings, name)
		}
	}
	if info.CrewLink != nil && info.ClosedAt.IsZero() && actor.SameAccount(*info.StartedBy) {
		granted := g.crewCodeMCPBindings(ctx, actor, info.CrewLink.AgentID)
		if bindings == nil {
			return actor, snapshot, granted, nil
		}
		for name, binding := range granted {
			if _, present := bindings[name]; !present {
				bindings[name] = binding
			}
		}
	}
	return actor, snapshot, bindings, nil
}

// Crew grants use the current agent spec even when the underlying ACP chat is reused.
func (g *Gateway) crewCodeMCPBindings(ctx context.Context, actor session.Actor, agentID string) map[string]mcp.CodeServer {
	owner, err := g.store.CrewOwner(ctx, actor.Incarnation)
	if err != nil || !owner {
		if err != nil && obs.From(ctx) != nil {
			obs.From(ctx).Fail(errCodeMCPUnavailable)
		}
		return nil
	}
	agent, err := g.store.CrewAgent(ctx, actor.Incarnation, agentID)
	if err != nil || agent.RetiredAt != 0 || len(agent.Connectors) == 0 {
		if err != nil && !errors.Is(err, state.ErrCrewNotFound) {
			if event := obs.From(ctx); event != nil {
				event.Fail(errCodeMCPUnavailable)
			}
		}
		return nil
	}
	bindings := make(map[string]mcp.CodeServer, len(agent.Connectors))
	for _, id := range agent.Connectors {
		credential, err := g.loadMCPCredential(ctx, id)
		if err != nil || credential.Account != actor.User || credential.Match == "" ||
			(credential.Kind != mcp.CredentialOAuth && credential.Kind != mcp.CredentialHeader) || credential.State.Status == mcpStatusNeedsLogin {
			continue
		}
		label := codeMCPNameChars.ReplaceAllString(credential.Label, "_")
		name := "crew_" + label[:min(len(label), 32)] + "_" + id[max(0, len(id)-8):]
		bindings[name] = mcp.CodeServer{URL: credential.Match, Credential: id}
	}
	return bindings
}

func (g *Gateway) codeMCPAccount(ctx context.Context, account string) bool {
	bound, err := g.localActor(ctx)
	return err == nil && bound.Account && bound.User == account
}

func codeMCPPrefix(server string) string {
	return "mcp__" + codeMCPNameChars.ReplaceAllString(server, "_") + "__"
}

// shortcut: use the longest matching server prefix and withhold ambiguous aliases;
// disambiguate names if a project needs both colliding tools.
func codeMCPServer(bindings map[string]mcp.CodeServer, name string) (string, bool) {
	var server string
	var prefixLen int
	var unique bool
	for candidate := range bindings {
		prefix := codeMCPPrefix(candidate)
		if len(prefix) < prefixLen || len(name) <= len(prefix) || !strings.HasPrefix(name, prefix) {
			continue
		}
		if len(prefix) == prefixLen {
			unique = false
			continue
		}
		server, prefixLen, unique = candidate, len(prefix), true
	}
	return server, unique
}

// CodeMCPTools discovers connected tools on demand, leaving failed upstreams
// out of the results when the other servers and local tools are still usable.
func (g *Gateway) CodeMCPTools(ctx context.Context) (_ []*sdk.Tool, result error) {
	ctx, event := obs.Start(ctx, "gateway.code_mcp", "discover")
	defer func() { event.Fail(result); event.End() }()
	actor, snapshot, bindings, err := g.codeMCPBindings(ctx)
	if err != nil {
		return nil, err
	}
	ctx, cancel := context.WithTimeout(ctx, codeMCPDiscovery)
	defer cancel()
	var tools []*sdk.Tool
	for name, binding := range bindings {
		c, _, release, err := g.acquireCodeMCP(ctx, actor, snapshot, name, binding)
		if err != nil {
			event.Fail(err)
			continue
		}
		for alias, tool := range c.tools {
			if server, ok := codeMCPServer(bindings, alias); ok && server == name {
				qualified := *tool
				qualified.Name = alias
				tools = append(tools, &qualified)
			}
		}
		release()
	}
	return tools, nil
}

func (c *codeMCPClient) list(ctx context.Context, server string) error {
	c.tools = make(map[string]*sdk.Tool)
	ambiguous := make(map[string]bool)
	var listedBytes int
	for tool, err := range c.conn.Tools(ctx, nil) {
		if err != nil {
			return err
		}
		data, err := json.Marshal(tool)
		if err != nil || len(data) > codeMCPResultSize || c.containsSecret(data) {
			continue
		}
		listedBytes += len(data)
		if listedBytes > codeMCPCatalogSize {
			break
		}
		name := codeMCPPrefix(server) + codeMCPNameChars.ReplaceAllString(tool.Name, "_")
		if _, exists := c.tools[name]; exists {
			ambiguous[name] = true
			delete(c.tools, name)
		}
		if !ambiguous[name] {
			c.tools[name] = tool
		}
		if len(c.tools)+len(ambiguous) == codeMCPMaxTools {
			break
		}
	}
	return nil
}

// CallCodeMCPTool dispatches a named tool over the chat's connection. Upstream
// and HTTP errors may contain arbitrary text, including reflected headers.
func (g *Gateway) CallCodeMCPTool(ctx context.Context, name string, input json.RawMessage) (_ json.RawMessage, callErr error) {
	ctx, event := obs.Start(ctx, "gateway.code_mcp", "call")
	defer func() {
		if errors.Is(callErr, errCodeMCPToolFailed) {
			event.Fail(errCodeMCPToolFailed) // Upstream text belongs in the cell, not diagnostics.
		} else {
			event.Fail(callErr)
		}
		event.End()
	}()
	actor, snapshot, bindings, err := g.codeMCPBindings(ctx)
	if err != nil {
		return nil, err
	}
	server, ok := codeMCPServer(bindings, name)
	if !ok {
		return nil, errors.New("unknown connected MCP tool")
	}
	c, ctx, release, err := g.acquireCodeMCP(ctx, actor, snapshot, server, bindings[server])
	if err != nil {
		return nil, err
	}
	defer release()
	tool := c.tools[name]
	if tool == nil {
		return nil, errors.New("unknown connected MCP tool")
	}
	result, err := c.conn.CallTool(ctx, &sdk.CallToolParams{Name: tool.Name, Arguments: input})
	if err != nil || result.IsError {
		g.dropCodeMCP(ctx, codeMCPKey{actor.Chat, server}, c, err)
		return nil, c.toolError(result, err, input)
	}
	data, err := json.Marshal(codeMCPValue(result))
	if err != nil || len(data) > codeMCPResultSize || c.containsSecret(data) {
		return nil, errCodeMCPToolFailed
	}
	return data, nil
}

func (c *codeMCPClient) toolError(result *sdk.CallToolResult, err error, input json.RawMessage) error {
	var suffix string
	var detail string
	var rpcErr *jsonrpc.Error
	switch {
	case errors.As(err, &rpcErr):
		suffix = fmt.Sprintf(" (JSON-RPC %d)", rpcErr.Code)
		detail = rpcErr.Message
	case err == nil:
		var texts []string
		for _, content := range result.Content {
			if text, ok := content.(*sdk.TextContent); ok {
				texts = append(texts, text.Text)
			}
		}
		detail = strings.Join(texts, "\n")
	}
	detail = strings.TrimSpace(detail)
	if detail != "" {
		encoded, _ := json.Marshal(detail)
		if !c.containsSecret(encoded) && !c.containsSecret([]byte(detail)) {
			detail = redactCodeMCPError(detail, input, c.errorSecrets)
			if len(detail) > codeMCPErrorSize {
				end := codeMCPErrorSize - len("…")
				for !utf8.RuneStart(detail[end]) {
					end--
				}
				detail = detail[:end] + "…"
			}
			suffix += ": " + detail
		}
	}
	if suffix == "" {
		return errCodeMCPToolFailed
	}
	return fmt.Errorf("%w%s", errCodeMCPToolFailed, suffix)
}

func redactCodeMCPError(detail string, input json.RawMessage, staged []string) string {
	var arguments any
	decoder := json.NewDecoder(bytes.NewReader(input))
	decoder.UseNumber()
	if decoder.Decode(&arguments) != nil {
		return "[redacted]"
	}
	var matches []string
	add := func(value string) {
		if value != "" && strings.Contains(detail, value) {
			matches = append(matches, value)
		}
	}
	addString := func(value string) {
		add(value)
		quoted := strconv.Quote(value)
		add(quoted[1 : len(quoted)-1])
		encoded, _ := json.Marshal(value)
		add(string(encoded[1 : len(encoded)-1]))
	}
	for _, value := range staged {
		addString(value)
	}
	var walk func(any)
	walk = func(value any) {
		switch value := value.(type) {
		case map[string]any:
			for _, child := range value {
				walk(child)
			}
		case []any:
			for _, child := range value {
				walk(child)
			}
		case string:
			addString(value)
		case json.Number:
			add(value.String())
		case bool:
			add(strconv.FormatBool(value))
		}
	}
	walk(arguments)
	if len(matches) == 0 {
		return detail
	}
	// Prefer the whole value when one argument is a prefix of another.
	slices.SortFunc(matches, func(a, b string) int { return len(b) - len(a) })
	var replacements []string
	for _, value := range matches {
		replacements = append(replacements, value, "[redacted]")
	}
	return strings.NewReplacer(replacements...).Replace(detail)
}

// codeMCPValue is what a script receives: the structured result, else the text of an all-text
// result as one string, else the whole result.
func codeMCPValue(result *sdk.CallToolResult) any {
	if result.StructuredContent != nil {
		return result.StructuredContent
	}
	var texts []string
	for _, content := range result.Content {
		text, ok := content.(*sdk.TextContent)
		if !ok {
			return result
		}
		texts = append(texts, text.Text)
	}
	return strings.Join(texts, "\n")
}

func (g *Gateway) dropCodeMCP(ctx context.Context, key codeMCPKey, c *codeMCPClient, err error) {
	if !errors.Is(err, sdk.ErrConnectionClosed) && !errors.Is(err, sdk.ErrSessionMissing) {
		return
	}
	g.codeMCPMu.Lock()
	owned := g.codeMCP[key] == c
	if owned {
		delete(g.codeMCP, key)
	}
	g.codeMCPMu.Unlock()
	if owned {
		c.close(ctx)
	}
}

func (g *Gateway) acquireCodeMCP(ctx context.Context, actor session.Actor, snapshot os.FileInfo, name string, binding mcp.CodeServer) (*codeMCPClient, context.Context, func(), error) {
	key := codeMCPKey{actor.Chat, name}
	g.codeMCPMu.Lock()
	// A stop or reload may have replaced the snapshot since it was read.
	current, err := os.Stat(codeMCPBridgePath(g.options.Home, actor.Chat))
	if g.codeMCPClosed || !(snapshot == nil && errors.Is(err, os.ErrNotExist) || err == nil && os.SameFile(snapshot, current)) {
		g.codeMCPMu.Unlock()
		return nil, nil, nil, errCodeMCPUnavailable
	}
	c := g.codeMCP[key]
	stale := c != nil && (c.credential != binding.Credential || (c.snapshot != nil || snapshot != nil) && !os.SameFile(c.snapshot, snapshot))
	old := c
	if c == nil || stale {
		lifetime, cancel := context.WithCancel(context.Background())
		c = &codeMCPClient{snapshot: snapshot, credential: binding.Credential, ctx: lifetime, cancel: cancel, ready: make(chan struct{})}
		if g.codeMCP == nil {
			g.codeMCP = make(map[codeMCPKey]*codeMCPClient)
		}
		g.codeMCP[key] = c
	}
	c.users++
	g.codeMCPMu.Unlock()

	callCtx, cancel := context.WithCancel(ctx)
	stop := context.AfterFunc(c.ctx, cancel)
	release := func() {
		stop()
		cancel()
		g.codeMCPMu.Lock()
		c.users--
		c.lastUsed = g.wallNow()
		g.codeMCPMu.Unlock()
	}
	if c != old {
		if stale {
			old.close(ctx)
		}
		openCtx, stopOpen := context.WithTimeout(callCtx, time.Minute)
		c.conn = g.connectCodeMCP(openCtx, actor.User, binding, c)
		if c.conn != nil && c.list(openCtx, name) != nil {
			_ = c.conn.Close()
			c.cleanup()
			c.conn = nil
		}
		stopOpen()
		if c.conn == nil {
			g.codeMCPMu.Lock()
			if g.codeMCP[key] == c {
				delete(g.codeMCP, key)
			}
			g.codeMCPMu.Unlock()
			c.cancel()
		}
		close(c.ready)
	}
	select {
	case <-callCtx.Done():
	case <-c.ready:
		if c.conn != nil && callCtx.Err() == nil && c.ctx.Err() == nil {
			return c, callCtx, release, nil
		}
	}
	release()
	return nil, nil, nil, errCodeMCPUnavailable
}

func (g *Gateway) connectCodeMCP(ctx context.Context, account string, binding mcp.CodeServer, c *codeMCPClient) *sdk.ClientSession {
	var credential *bridgeCredential
	if binding.Credential != "" {
		credential = &bridgeCredential{fetch: func(ctx context.Context, rejected int64) (mcpBridgeSecret, error) {
			row, err := g.loadMCPCredential(ctx, binding.Credential)
			if err != nil || row.Account != account || (row.Kind == mcp.CredentialEnv) != (binding.Command != "") || !g.codeMCPAccount(ctx, account) {
				return mcpBridgeSecret{}, errCodeMCPUnavailable
			}
			secret, err := g.freshMCPSecret(ctx, binding.Credential, rejected)
			if err != nil {
				return mcpBridgeSecret{}, errCodeMCPUnavailable
			}
			c.remember(secret)
			return secret, nil
		}}
	}
	if binding.Command != "" {
		return g.connectCodeMCPCommand(ctx, binding, credential, c)
	}
	endpoint, err := url.Parse(binding.URL)
	if err != nil || endpoint.User != nil || endpoint.Host == "" || endpoint.Scheme != "https" && endpoint.Scheme != "http" {
		return nil
	}
	for _, value := range binding.Headers {
		c.errorSecrets = append(c.errorSecrets, value)
		if token, ok := strings.CutPrefix(value, "Bearer "); ok {
			c.errorSecrets = append(c.errorSecrets, token)
		}
	}
	client := mcpOutboundClient()
	base := client.Transport.(*http.Transport)
	client.Transport = &bridgeTransport{
		credential: credential, headers: binding.Headers, base: base,
		maxResponseBytes: codeMCPWireSize,
		allow: func(r *http.Request) bool {
			return r.URL.Scheme == endpoint.Scheme && strings.EqualFold(r.URL.Host, endpoint.Host) && r.URL.User == nil
		},
	}
	var transport sdk.Transport = &sdk.StreamableClientTransport{Endpoint: binding.URL, HTTPClient: client, DisableStandaloneSSE: true, MaxEventSize: codeMCPWireSize}
	// SSE's GET has to outlive the particular search or call that opened it.
	connectCtx, cancel := context.WithCancel(context.WithoutCancel(ctx))
	stop := context.AfterFunc(ctx, cancel)
	if binding.SSE {
		client.Timeout = 0
		transport = &sdk.SSEClientTransport{Endpoint: binding.URL, HTTPClient: client, MaxEventSize: codeMCPWireSize}
	}
	sdkClient := sdk.NewClient(&sdk.Implementation{Name: "agentpack", Version: "1"}, &sdk.ClientOptions{
		Logger: slog.New(slog.DiscardHandler),
	})
	conn, err := sdkClient.Connect(connectCtx, transport, nil)
	if !stop() || err != nil {
		cancel()
		if conn != nil {
			_ = conn.Close()
		}
		base.CloseIdleConnections()
		return nil
	}
	// Keep the successful SSE stream beyond the initiating call, and release
	// its context and this client's pooled sockets once the session closes.
	c.cleanup = func() {
		cancel()
		base.CloseIdleConnections()
	}
	return conn
}

// connectCodeMCPCommand starts a local MCP server for one chat, as the agent would have: in the
// chat folder unless the server names its own, with its staged environment and, for a Vault env
// connection, that connection's values.
func (g *Gateway) connectCodeMCPCommand(ctx context.Context, binding mcp.CodeServer, credential *bridgeCredential, c *codeMCPClient) *sdk.ClientSession {
	expand := func(value string) string {
		return os.Expand(value, func(name string) string {
			name, fallback, _ := strings.Cut(name, ":-")
			if value, ok := os.LookupEnv(name); ok && value != "" {
				return value
			}
			return fallback
		})
	}
	// The process lives with the connection, not with the call that opened it.
	command := exec.CommandContext(c.ctx, expand(binding.Command))
	for _, arg := range binding.Args {
		command.Args = append(command.Args, expand(arg))
	}
	command.Dir = binding.Cwd
	command.Env = os.Environ()
	for key, value := range binding.Env {
		value = expand(value)
		command.Env = append(command.Env, key+"="+value)
		c.errorSecrets = append(c.errorSecrets, value)
	}
	if credential != nil {
		secret, err := credential.get(ctx)
		if err != nil {
			return nil
		}
		for key, value := range secret.Env {
			command.Env = append(command.Env, key+"="+value)
			c.rememberValue(value)
		}
	}
	sdkClient := sdk.NewClient(&sdk.Implementation{Name: "agentpack", Version: "1"}, &sdk.ClientOptions{Logger: slog.New(slog.DiscardHandler)})
	conn, err := sdkClient.Connect(ctx, &sdk.CommandTransport{Command: command}, nil)
	if err != nil {
		return nil
	}
	c.cleanup = func() {}
	return conn
}

func (c *codeMCPClient) close(ctx context.Context) {
	c.cancel() // stop in-flight calls before the SDK waits for them
	<-c.ready
	if c.conn != nil {
		if err := c.conn.Close(); err != nil {
			_, event := obs.Start(ctx, "gateway.code_mcp", "close")
			event.Fail(errors.New("connected MCP close failed"))
			event.End()
		}
		c.cleanup()
	}
}

// The reaper closes naturally ended/dead workers and unused connections. An
// explicit stop checks its chat as soon as the worker returns, and shutdown
// drops all clients and bars new ones.
func (g *Gateway) closeCodeMCP(ctx context.Context, chat string, all bool) {
	now := g.wallNow()
	var closing []*codeMCPClient
	g.codeMCPMu.Lock()
	if all {
		g.codeMCPClosed = true
	}
	for key, client := range g.codeMCP {
		if !all && chat != "" && key.chat != chat {
			continue
		}
		if !all {
			current, err := os.Stat(codeMCPBridgePath(g.options.Home, key.chat))
			if err == nil && os.SameFile(client.snapshot, current) {
				info, err := session.StoredSession(ctx, g.store.Reader, key.chat)
				stopped := errors.Is(err, session.ErrSessionNotFound) || err == nil && (!info.EndedAt.IsZero() || !info.Tools)
				if !stopped && (chat != "" || client.users != 0 || now.Sub(client.lastUsed) < codeMCPIdle) {
					continue
				}
			}
		}
		delete(g.codeMCP, key)
		client.cancel()
		closing = append(closing, client)
	}
	g.codeMCPMu.Unlock()
	var group sync.WaitGroup
	for _, client := range closing {
		group.Go(func() { client.close(ctx) })
	}
	group.Wait()
}
