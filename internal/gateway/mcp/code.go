package mcp

import (
	"context"
	"crypto/rand"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"reflect"
	"regexp"
	"slices"
	"sort"
	"strconv"
	"strings"
	"sync"
	"time"
	"unicode/utf8"

	"github.com/dop251/goja"
	"github.com/dop251/goja/parser"
	"github.com/dop251/goja_nodejs/eventloop"
	"github.com/google/jsonschema-go/jsonschema"
	"github.com/modelcontextprotocol/go-sdk/mcp"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/session"
)

const (
	codeCellRetention   = 10 * time.Minute
	codeDefaultYield    = 10 * time.Second
	codeMaxCellLife     = 30 * time.Minute
	codeOutputBudget    = 40 << 10
	codeMaxCellsPerChat = 4
	codeMaxPendingCalls = 1024
	codeTSTypeBudget    = 16 << 10
)

var (
	codeExcluded = map[string]bool{"execute": true, "wait_cell": true, "tool_search": true}
	pragmaLine   = regexp.MustCompile(`^[ \t]*//[ \t]*@exec:[ \t]*(\{.*\})[ \t\r]*$`)
	codeLine     = regexp.MustCompile(`cell:(\d+):\d+`)
)

type codeEngine struct {
	m     *Server
	mu    sync.Mutex
	cells map[string]*codeCell // id -> cell
	// shortcut: per-chat store is gateway memory only; lost on restart
	store map[string]map[string]json.RawMessage
}

func newCodeEngine(m *Server) *codeEngine {
	return &codeEngine{m: m, cells: map[string]*codeCell{}, store: map[string]map[string]json.RawMessage{}}
}

type codeExecLimits struct {
	YieldMS         int `json:"yield_time_ms,omitempty"`
	MaxOutputTokens int `json:"max_output_tokens,omitempty"`
}

type codeExecuteIn struct {
	Code string `json:"code"`
}

type codeExecuteOut struct {
	Message   string `json:"message,omitempty"`
	Cut       string `json:"cut,omitempty"`
	Output    string `json:"output,omitempty"`
	Result    any    `json:"result,omitempty"`
	Error     string `json:"error,omitempty"`
	Line      int    `json:"line,omitempty"`
	Running   bool   `json:"running,omitempty"`
	CellID    string `json:"cell_id"`
	Truncated bool   `json:"truncated,omitempty"`
}

type codeWaitIn struct {
	CellID string `json:"cell_id"`
	codeExecLimits
	Terminate bool `json:"terminate,omitempty"`
}

type codeSearchIn struct {
	Query string `json:"query"`
	Limit int    `json:"limit,omitempty"`
}

type codeSearchOut struct {
	Declarations string `json:"declarations"`
}

func parseExecPragma(code string) (codeExecLimits, string) {
	limits := codeExecLimits{YieldMS: int(codeDefaultYield / time.Millisecond), MaxOutputTokens: 10_000}
	first, rest, _ := strings.Cut(code, "\n")
	if match := pragmaLine.FindStringSubmatch(first); match != nil {
		_ = json.Unmarshal([]byte(match[1]), &limits)
		code = "\n" + rest // Preserve the line numbers of the original input.
	}
	if limits.YieldMS <= 0 {
		limits.YieldMS = int(codeDefaultYield / time.Millisecond)
	}
	if limits.MaxOutputTokens <= 0 {
		limits.MaxOutputTokens = 10_000
	}
	return limits, code
}

func (e *codeEngine) registerTools(m *Server, server *mcp.Server, cat *catalog) {
	desc := e.executeDescription(cat)
	addTool(m, server, cat, "execute", desc, mutating, func(ctx context.Context, _ *mcp.CallToolRequest, in codeExecuteIn) (*mcp.CallToolResult, codeExecuteOut, error) {
		return e.handleExecute(ctx, cat, in)
	})
	addTool(m, server, cat, "wait_cell", "Wait for a script cell by cell_id. Returns new output, an error, or the final result. Set terminate to stop the cell. max_output_tokens defaults to the execute budget.", mutating, func(ctx context.Context, _ *mcp.CallToolRequest, in codeWaitIn) (*mcp.CallToolResult, codeExecuteOut, error) {
		return e.handleWait(ctx, in)
	})
	addTool(m, server, cat, "tool_search", "Search agentpack and connected MCP tools by name and description; returns TypeScript declarations.", readOnly, func(ctx context.Context, _ *mcp.CallToolRequest, in codeSearchIn) (*mcp.CallToolResult, codeSearchOut, error) {
		return e.handleSearch(ctx, cat, in)
	})
}

func (e *codeEngine) executeDescription(cat *catalog) string {
	var b strings.Builder
	b.WriteString("Run JavaScript that chains agentpack and connected MCP tools. Optional first line: // @exec: {\"yield_time_ms\": N, \"max_output_tokens\": N}. ")
	b.WriteString("Globals: tools.<name>(input) for each catalog tool (excluding execute, wait_cell, tool_search); tools.wait for sessions; tools.sh(cmd or {cmd, cwd?, timeout_ms?, node?}) for shell; ")
	b.WriteString("Use tool_search to discover connected tools named tools.mcp__server__tool. ")
	b.WriteString("text(value), console.log, store(key,value), load(key), yield_control(), exit(), setTimeout, clearTimeout. ")
	b.WriteString("When a cell is still running, call wait_cell with its cell_id. Catalog tools:\n")
	for _, entry := range cat.entries {
		if codeExcluded[entry.name] {
			continue
		}
		sentence, _, _ := strings.Cut(entry.description, ". ")
		fmt.Fprintf(&b, "- %s: %s.\n", entry.name, sentence)
	}
	return b.String()
}

func (e *codeEngine) handleExecute(ctx context.Context, cat *catalog, in codeExecuteIn) (*mcp.CallToolResult, codeExecuteOut, error) {
	actor, _ := session.ActorFrom(ctx)
	if actor.Chat == "" {
		return nil, codeExecuteOut{}, errors.New("execute is for a chat agent")
	}
	limits, code := parseExecPragma(in.Code)
	id, err := newCellID()
	if err != nil {
		return nil, codeExecuteOut{}, err
	}
	runCtx, cancel := context.WithTimeout(context.WithoutCancel(ctx), codeMaxCellLife)
	cell := &codeCell{
		e: e, id: id, chat: actor.Chat, ctx: runCtx, cancel: cancel,
		maxOutputTokens: limits.MaxOutputTokens, done: make(chan struct{}), yield: make(chan struct{}, 1), waiters: 1,
	}
	if err := e.reserveCell(cell); err != nil {
		cancel()
		return nil, codeExecuteOut{}, err
	}
	go cell.start(cat, code)

	out, err := cell.wait(ctx, limits, false)
	if err != nil {
		cancel() // The caller never received the cell ID.
		return nil, codeExecuteOut{}, err
	}
	return nil, out, nil
}

func (e *codeEngine) handleWait(ctx context.Context, in codeWaitIn) (*mcp.CallToolResult, codeExecuteOut, error) {
	actor, _ := session.ActorFrom(ctx)
	e.mu.Lock()
	cell := e.cells[in.CellID]
	e.mu.Unlock()
	if cell == nil || cell.chat != actor.Chat {
		return nil, codeExecuteOut{}, errors.New("unknown cell")
	}
	cell.mu.Lock()
	cell.waiters++
	cell.mu.Unlock()
	out, err := cell.wait(ctx, in.codeExecLimits, in.Terminate)
	return nil, out, err
}

func (e *codeEngine) handleSearch(ctx context.Context, cat *catalog, in codeSearchIn) (*mcp.CallToolResult, codeSearchOut, error) {
	limit := in.Limit
	if limit <= 0 {
		limit = 10
	}
	terms := strings.Fields(strings.ToLower(in.Query))
	type scored struct {
		score int
		entry toolCatalogEntry
	}
	var hits []scored
	entries := slices.Clone(cat.entries)
	tools, err := e.m.host.CodeMCPTools(ctx)
	if err != nil {
		return nil, codeSearchOut{}, err
	}
	for _, tool := range tools {
		var schema *jsonschema.Schema
		if raw, err := json.Marshal(tool.InputSchema); err == nil {
			_ = json.Unmarshal(raw, &schema)
		}
		entries = append(entries, toolCatalogEntry{name: tool.Name, description: tool.Description, input: schema})
	}
	for _, entry := range entries {
		if codeExcluded[entry.name] {
			continue
		}
		text := strings.ToLower(entry.name + " " + entry.description)
		score := 0
		for _, term := range terms {
			if strings.Contains(entry.name, term) {
				score += 4
			}
			if strings.Contains(text, term) {
				score++
			}
		}
		if score > 0 || len(terms) == 0 {
			hits = append(hits, scored{score, entry})
		}
	}
	sort.Slice(hits, func(i, j int) bool {
		if hits[i].score != hits[j].score {
			return hits[i].score > hits[j].score
		}
		return hits[i].entry.name < hits[j].entry.name
	})
	if len(hits) > limit {
		hits = hits[:limit]
	}
	var b strings.Builder
	for _, hit := range hits {
		ts, truncated := schemaToTS(hit.entry.name, hit.entry.input)
		if truncated {
			ts += "\n// …declarations truncated to 16 KiB"
		}
		b.WriteString(ts)
		b.WriteByte('\n')
	}
	return nil, codeSearchOut{Declarations: b.String()}, nil
}

func newCellID() (string, error) {
	var b [8]byte
	if _, err := rand.Read(b[:]); err != nil {
		return "", err
	}
	return hex.EncodeToString(b[:]), nil
}

func (e *codeEngine) reserveCell(cell *codeCell) error {
	e.mu.Lock()
	defer e.mu.Unlock()
	running := 0
	for _, other := range e.cells {
		if other.chat == cell.chat && !other.finished() {
			running++
		}
	}
	if running >= codeMaxCellsPerChat {
		return fmt.Errorf("at most %d running cells per chat", codeMaxCellsPerChat)
	}
	e.cells[cell.id] = cell
	return nil
}

func (e *codeEngine) forgetCell(id string) {
	e.mu.Lock()
	defer e.mu.Unlock()
	delete(e.cells, id)
}

type codeCell struct {
	e               *codeEngine
	id, chat        string
	ctx             context.Context
	cancel          context.CancelFunc
	maxOutputTokens int
	done            chan struct{}
	yield           chan struct{}

	mu       sync.Mutex
	waiters  int
	resume   chan struct{}
	output   strings.Builder
	produced int
	result   codeExecuteOut
	expiry   *time.Timer // nil once the final result has been taken

	// These counters are only accessed on the event loop, or after it stops.
	pending int
	nested  int
}

func (c *codeCell) finished() bool {
	select {
	case <-c.done:
		return true
	default:
		return false
	}
}

func (c *codeCell) appendOutput(s string) {
	c.mu.Lock()
	defer c.mu.Unlock()
	c.produced += len(s)
	c.output.WriteString(s[:min(len(s), codeOutputBudget-c.output.Len())])
}

func (c *codeCell) takeOutput(out *codeExecuteOut, tokens int) {
	budget := min(tokens, codeOutputBudget/4) * 4
	raw, produced := c.output.String(), c.produced
	c.output.Reset()
	c.produced = 0

	if produced <= budget {
		out.Output = raw
		return
	}
	out.Truncated = true
	keep := min(budget, len(raw))
	for {
		for keep > 0 && keep < len(raw) && !utf8.RuneStart(raw[keep]) {
			keep--
		}
		marker := fmt.Sprintf("[… %d bytes cut]", produced-keep)
		if keep+len(marker) <= budget {
			out.Output = raw[:keep] + marker
			return
		}
		if keep == 0 {
			out.Cut = marker // The marker can exceed a tiny explicit output budget.
			return
		}
		keep = max(0, budget-len(marker))
	}
}

func (c *codeCell) wait(ctx context.Context, limits codeExecLimits, terminate bool) (codeExecuteOut, error) {
	var waitErr error
	if terminate {
		c.cancel()
		select {
		case <-ctx.Done():
			waitErr = ctx.Err()
		case <-c.done:
		}
	} else {
		delay := codeDefaultYield
		if limits.YieldMS > 0 {
			delay = time.Duration(min(limits.YieldMS, int(codeMaxCellLife/time.Millisecond))) * time.Millisecond
		}
		timer := time.NewTimer(delay)
		defer timer.Stop()
		select {
		case <-ctx.Done():
			waitErr = ctx.Err()
		case <-c.done:
		case <-c.yield:
		case <-timer.C:
		}
	}

	c.mu.Lock()
	defer c.mu.Unlock()
	c.waiters--
	if c.resume != nil {
		select {
		case <-c.yield:
		default:
		}
		close(c.resume)
		c.resume = nil
	}
	out := codeExecuteOut{}
	if waitErr != nil {
		return out, waitErr
	}
	if c.finished() {
		if c.expiry == nil || !c.expiry.Stop() {
			return out, errors.New("unknown cell")
		}
		c.expiry = nil
		out = c.result
		c.e.forgetCell(c.id)
	} else {
		out.Running = true
		out.Message = fmt.Sprintf("Script running with cell ID %s. Call wait_cell with this cell_id.", c.id)
	}
	out.CellID = c.id
	tokens := limits.MaxOutputTokens
	if tokens <= 0 {
		tokens = c.maxOutputTokens
	}
	c.takeOutput(&out, tokens)
	return out, nil
}

func (c *codeCell) start(cat *catalog, code string) {
	_, event := obs.Start(c.ctx, "gateway.code_cell", "run")
	started := time.Now()
	out := c.run(cat, code)
	outcome := "ok"
	if out.Error != "" {
		outcome = "error"
		event.Fail(errors.New("code cell failed"))
	}
	event.Set("nested_calls", c.nested)
	event.Set("duration_ms", time.Since(started).Milliseconds())
	event.Set("outcome", outcome)
	event.End()

	c.mu.Lock()
	defer c.mu.Unlock()
	c.result = out
	c.expiry = time.AfterFunc(codeCellRetention, func() { c.e.forgetCell(c.id) })
	close(c.done)
}

func (c *codeCell) run(cat *catalog, code string) codeExecuteOut {
	// shortcut: goja has no per-cell heap cap. Use a memory-limited runtime if cells need heap isolation.
	loop := eventloop.NewEventLoop(eventloop.EnableConsole(false))
	ready := make(chan *goja.Runtime, 1)
	finished := make(chan codeExecuteOut, 1)
	loop.Start()
	loop.RunOnLoop(func(vm *goja.Runtime) {
		ready <- vm
		complete := func(out codeExecuteOut) {
			select {
			case finished <- out:
			default:
			}
		}
		c.runScript(loop, vm, cat, code, complete)
	})

	vm := <-ready
	defer func() {
		c.cancel()
		vm.Interrupt("cell finished")
		loop.Terminate()
	}()
	select {
	case out := <-finished:
		return out
	case <-c.ctx.Done():
		return codeExecuteOut{Error: c.ctx.Err().Error()}
	}
}

func (c *codeCell) runScript(loop *eventloop.EventLoop, vm *goja.Runtime, cat *catalog, code string, complete func(codeExecuteOut)) {
	vm.SetParserOptions(parser.WithDisableSourceMaps)
	globals := vm.GlobalObject()
	for _, name := range []string{"require", "setInterval", "clearInterval", "setImmediate", "clearImmediate"} {
		_ = globals.Delete(name)
	}
	// The loop's native clearTimeout expects a Go timer handle. Guard its
	// argument so goja cannot convert a plain JS object into a zero-value timer.
	clearTimeout, _ := goja.AssertFunction(vm.Get("clearTimeout"))
	_ = vm.Set("clearTimeout", func(call goja.FunctionCall) goja.Value {
		if timer := call.Argument(0); timer.ExportType() == reflect.TypeFor[*eventloop.Timer]() {
			_, _ = clearTimeout(goja.Undefined(), timer)
		}
		return goja.Undefined()
	})
	jsonObject := vm.Get("JSON").ToObject(vm)
	parse, _ := goja.AssertFunction(jsonObject.Get("parse"))
	stringify, _ := goja.AssertFunction(jsonObject.Get("stringify"))

	// Capture the built-in then before the script can change its prototype.
	promiseProto := vm.Get("Promise").ToObject(vm).Get("prototype").ToObject(vm)
	then, _ := goja.AssertFunction(promiseProto.Get("then"))
	describe, err := vm.RunString(`(string => reason => [string(reason), typeof reason?.stack === "string" ? reason.stack : ""])(String)`)
	if err != nil {
		complete(cellError(err.Error(), ""))
		return
	}
	describeError, _ := goja.AssertFunction(describe)
	rejection := func(reason goja.Value) codeExecuteOut {
		details, err := describeError(goja.Undefined(), reason)
		if err != nil {
			return cellError("Script threw a value that could not be formatted", "")
		}
		parts := details.ToObject(vm)
		return cellError(parts.Get("0").String(), parts.Get("1").String())
	}
	fail := func(err error) {
		if ex, ok := err.(*goja.Exception); ok {
			out := rejection(ex.Value())
			for _, frame := range ex.Stack() {
				if frame.SrcName() == "cell" {
					out.Line = max(0, frame.Position().Line-1)
					break
				}
			}
			complete(out)
			return
		}
		complete(cellError(err.Error(), ""))
	}

	// Let the loop schedule timers, but skip any callback dispatched after
	// shutdown starts. An interrupt only stops the JS invocation it hits.
	setTimeout, _ := goja.AssertFunction(vm.Get("setTimeout"))
	_ = vm.Set("setTimeout", func(call goja.FunctionCall) goja.Value {
		fn, ok := goja.AssertFunction(call.Argument(0))
		if !ok {
			return goja.Undefined()
		}
		wrapped := vm.ToValue(func(call goja.FunctionCall) goja.Value {
			if c.ctx.Err() == nil {
				if _, err := fn(goja.Undefined(), call.Arguments...); err != nil {
					fail(err)
				}
			}
			return goja.Undefined()
		})
		args := append([]goja.Value{wrapped}, call.Arguments[1:]...)
		val, err := setTimeout(goja.Undefined(), args...)
		if err != nil {
			panic(err)
		}
		return val
	})
	c.bindGlobals(loop, vm, cat, parse, stringify)
	_ = vm.Set("exit", func() {
		vm.Interrupt("exit")
		complete(codeExecuteOut{})
	})

	root, err := vm.RunScript("cell", "(async () => {\n"+code+"\n})()")
	if err != nil {
		fail(err)
		return
	}
	_, err = then(root, vm.ToValue(func(call goja.FunctionCall) goja.Value {
		value, err := stringify(goja.Undefined(), call.Argument(0))
		var result any
		if err == nil && !goja.IsUndefined(value) {
			err = json.Unmarshal([]byte(value.String()), &result)
		}
		if err != nil {
			fail(err)
		} else {
			complete(codeExecuteOut{Result: result})
		}
		return goja.Undefined()
	}), vm.ToValue(func(call goja.FunctionCall) goja.Value {
		complete(rejection(call.Argument(0)))
		return goja.Undefined()
	}))
	if err != nil {
		fail(err)
	}
}

func cellError(message, stack string) codeExecuteOut {
	out := codeExecuteOut{Error: message}
	match := codeLine.FindStringSubmatch(stack)
	if match == nil {
		match = codeLine.FindStringSubmatch(message)
	}
	if match != nil {
		line, _ := strconv.Atoi(match[1])
		out.Line = max(0, line-1) // Account for the async wrapper.
	}
	if out.Error == "" {
		out.Error = "Script threw an empty string"
	}
	return out
}

func (c *codeCell) callLoggedTool(ctx context.Context, name string, input json.RawMessage, call func(context.Context, json.RawMessage) (json.RawMessage, error)) (json.RawMessage, error) {
	finish := c.e.m.host.BeginCellTool(ctx, c.chat, network.CellToolStart{Cell: c.id, Title: name, Input: input})
	out, err := call(ctx, input)
	if finish != nil {
		finish(out, err)
	}
	return out, err
}

func (c *codeCell) bindGlobals(loop *eventloop.EventLoop, vm *goja.Runtime, cat *catalog, parse, stringify goja.Callable) {
	encode := func(value goja.Value) json.RawMessage {
		s, err := stringify(goja.Undefined(), value)
		if err != nil {
			panic(vm.NewTypeError("%s", err))
		}
		if goja.IsUndefined(s) {
			return json.RawMessage("null")
		}
		return json.RawMessage(s.String())
	}
	decode := func(data json.RawMessage) (goja.Value, error) {
		return parse(goja.Undefined(), vm.ToValue(string(data)))
	}
	async := func(input goja.Value, call func(context.Context, json.RawMessage) (json.RawMessage, error)) goja.Value {
		data := json.RawMessage("{}")
		if !goja.IsUndefined(input) {
			data = encode(input)
		}
		if c.pending >= codeMaxPendingCalls {
			panic(vm.NewTypeError("too many pending tool calls"))
		}
		promise, resolve, reject := vm.NewPromise()
		c.pending++
		c.nested++
		go func() {
			out, err := call(c.ctx, data)
			loop.RunOnLoop(func(vm *goja.Runtime) {
				if c.ctx.Err() != nil {
					return
				}
				c.pending--
				var value goja.Value
				if err == nil {
					value, err = decode(out)
				}
				if err != nil {
					_ = reject(vm.NewTypeError("%s", err))
				} else {
					_ = resolve(value)
				}
			})
		}()
		return vm.ToValue(promise)
	}

	tools := vm.NewObject()
	_ = tools.SetPrototype(nil)
	for _, entry := range cat.entries {
		if !codeExcluded[entry.name] {
			_ = tools.Set(entry.name, func(call goja.FunctionCall) goja.Value {
				return async(call.Argument(0), func(ctx context.Context, input json.RawMessage) (json.RawMessage, error) {
					return c.callLoggedTool(ctx, entry.name, input, entry.call)
				})
			})
		}
	}
	_ = tools.Set("sh", func(call goja.FunctionCall) goja.Value {
		return async(call.Argument(0), func(ctx context.Context, data json.RawMessage) (json.RawMessage, error) {
			var req network.ExecRequest
			var err error
			if data[0] == '"' {
				err = json.Unmarshal(data, &req.Cmd)
			} else {
				err = json.Unmarshal(data, &req)
			}
			if err != nil {
				if finish := c.e.m.host.BeginCellTool(ctx, c.chat, network.CellToolStart{Cell: c.id, Title: "sh", Input: data}); finish != nil {
					finish(nil, err)
				}
				return nil, err
			}
			req.Cell = c.id
			out, err := c.e.m.host.Exec(ctx, c.chat, req)
			if err != nil {
				return nil, err
			}
			return json.Marshal(out)
		})
	})
	connected := func(name string) goja.Value {
		return vm.ToValue(func(call goja.FunctionCall) goja.Value {
			return async(call.Argument(0), func(ctx context.Context, data json.RawMessage) (json.RawMessage, error) {
				return c.callLoggedTool(ctx, name, data, func(ctx context.Context, input json.RawMessage) (json.RawMessage, error) {
					return c.e.m.host.CallCodeMCPTool(ctx, name, input)
				})
			})
		})
	}
	// A direct call only opens its own server. Enumerating tools explicitly
	// discovers the connected catalog, just as tool_search does.
	listed := false
	ownKeys, _ := goja.AssertFunction(vm.Get("Reflect").ToObject(vm).Get("ownKeys"))
	_ = vm.Set("tools", vm.NewProxy(tools, &goja.ProxyTrapConfig{
		Get: func(target *goja.Object, name string, _ goja.Value) goja.Value {
			if value := target.Get(name); value != nil {
				return value
			}
			if strings.HasPrefix(name, "mcp__") {
				return connected(name)
			}
			return nil
		},
		OwnKeys: func(target *goja.Object) *goja.Object {
			if !listed {
				discovered, err := c.e.m.host.CodeMCPTools(c.ctx)
				if err != nil {
					panic(vm.NewTypeError("%s", err))
				}
				for _, tool := range discovered {
					if target.Get(tool.Name) == nil {
						_ = target.Set(tool.Name, connected(tool.Name))
					}
				}
				listed = true
			}
			keys, err := ownKeys(goja.Undefined(), target)
			if err != nil {
				panic(err)
			}
			return keys.ToObject(vm)
		},
	}))
	text := func(call goja.FunctionCall) goja.Value {
		switch value := call.Argument(0).(type) {
		case goja.String:
			c.appendOutput(value.String())
		default:
			c.appendOutput(string(encode(value)))
		}
		return goja.Undefined()
	}
	console := vm.NewObject()
	_ = console.Set("log", text)
	_ = vm.Set("text", console.Get("log"))
	_ = vm.Set("console", console)
	_ = vm.Set("store", func(key string, value goja.Value) {
		data := encode(value)
		c.e.mu.Lock()
		defer c.e.mu.Unlock()
		if c.e.store[c.chat] == nil {
			c.e.store[c.chat] = map[string]json.RawMessage{}
		}
		c.e.store[c.chat][key] = data
	})
	_ = vm.Set("load", func(key string) goja.Value {
		c.e.mu.Lock()
		data := c.e.store[c.chat][key]
		c.e.mu.Unlock()
		if data == nil {
			return goja.Null()
		}
		value, err := decode(data)
		if err != nil {
			panic(vm.NewTypeError("%s", err))
		}
		return value
	})
	_ = vm.Set("yield_control", func() {
		c.mu.Lock()
		if c.waiters == 0 || c.ctx.Err() != nil {
			c.mu.Unlock()
			return
		}
		// Pause JS at the yield boundary until a waiting request takes its output.
		resume := make(chan struct{})
		c.resume = resume
		c.yield <- struct{}{}
		c.mu.Unlock()
		select {
		case <-resume:
		case <-c.ctx.Done():
		}
	})
}

var tsIdentifier = regexp.MustCompile(`^[a-zA-Z_$][a-zA-Z0-9_$]*$`)

// schemaToTS renders JSON Schema as a TypeScript declare for one tool input.
func schemaToTS(name string, schema *jsonschema.Schema) (string, bool) {
	body, truncated := renderTSType(schema, 0)
	decl := fmt.Sprintf("declare function %s(input: %s): unknown;\n", name, body)
	if len(decl) > codeTSTypeBudget {
		return decl[:codeTSTypeBudget], true
	}
	return decl, truncated
}

func renderTSType(schema *jsonschema.Schema, depth int) (string, bool) {
	if schema == nil || depth > 12 {
		return "unknown", false
	}
	types := schema.Types
	if len(types) == 0 && schema.Type != "" {
		types = []string{schema.Type}
	}
	if slices.Contains(types, "object") || (len(types) == 0 && len(schema.Properties) > 0) {
		req := map[string]bool{}
		for _, k := range schema.Required {
			req[k] = true
		}
		var fields []string
		truncated := false
		keys := make([]string, 0, len(schema.Properties))
		for k := range schema.Properties {
			keys = append(keys, k)
		}
		sort.Strings(keys)
		for _, k := range keys {
			prop := schema.Properties[k]
			ts, tr := renderTSType(prop, depth+1)
			truncated = truncated || tr
			opt := ""
			if !req[k] {
				opt = "?"
			}
			comment := ""
			if prop != nil && prop.Description != "" {
				comment = fmt.Sprintf("  /** %s */\n", strings.ReplaceAll(prop.Description, "*/", ""))
			}
			if !tsIdentifier.MatchString(k) {
				k = strconv.Quote(k)
			}
			fields = append(fields, fmt.Sprintf("%s  %s%s: %s;", comment, k, opt, ts))
		}
		if len(fields) == 0 {
			return "Record<string, unknown>", truncated
		}
		return "{\n" + strings.Join(fields, "\n") + "\n}", truncated
	}
	if slices.Contains(types, "array") && schema.Items != nil {
		inner, tr := renderTSType(schema.Items, depth+1)
		return inner + "[]", tr
	}
	if len(schema.Enum) > 0 {
		var vals []string
		for _, e := range schema.Enum {
			vals = append(vals, fmt.Sprintf("%q", e))
		}
		return strings.Join(vals, " | "), false
	}
	switch {
	case slices.Contains(types, "string"):
		return "string", false
	case slices.Contains(types, "integer"):
		return "number", false
	case slices.Contains(types, "number"):
		return "number", false
	case slices.Contains(types, "boolean"):
		return "boolean", false
	default:
		return "unknown", false
	}
}
