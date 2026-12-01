package mcp

import (
	"context"
	"crypto/rand"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"regexp"
	"slices"
	"sort"
	"strings"
	"sync"
	"sync/atomic"
	"time"

	"github.com/fastschema/qjs"
	"github.com/google/jsonschema-go/jsonschema"
	"github.com/modelcontextprotocol/go-sdk/mcp"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/session"
)

const (
	codeMemoryBytes     = 64 << 20
	codeDefaultYield    = 10 * time.Second
	codeMaxCellLife     = 30 * time.Minute
	codeOutputBudget    = 40 << 10
	codeMaxCellsPerChat = 4
	codeMaxPendingCalls = 1024
	codeTSTypeBudget    = 16 << 10
)

var (
	codeModOnce   sync.Once
	codeModErr    error
	codeExcluded  = map[string]bool{"execute": true, "wait": true, "tool_search": true}
	pragmaLine    = regexp.MustCompile(`(?m)^\s*//\s*@exec:\s*(\{.*\})\s*$`)
	removedGlobal = []string{"fetch", "ALL_TOOLS", "import", "image", "notify"}
)

type codeEngine struct {
	m      *Server
	mu     sync.Mutex
	cells  map[string]*codeCell // id -> cell
	byChat map[string][]string
	// shortcut: per-chat store is gateway memory only; lost on restart
	store map[string]map[string]json.RawMessage
}

func newCodeEngine(m *Server) *codeEngine {
	return &codeEngine{m: m, cells: map[string]*codeCell{}, byChat: map[string][]string{}, store: map[string]map[string]json.RawMessage{}}
}

type codeExecLimits struct {
	YieldMS         int `json:"yield_time_ms,omitempty"`
	MaxOutputTokens int `json:"max_output_tokens,omitempty"`
}

type codeExecuteIn struct {
	Code string `json:"code"`
}

type codeExecuteOut struct {
	Output    string `json:"output,omitempty"`
	Result    any    `json:"result,omitempty"`
	Error     string `json:"error,omitempty"`
	Line      int    `json:"line,omitempty"`
	Running   bool   `json:"running,omitempty"`
	CellID    string `json:"cell_id,omitempty"`
	Truncated bool   `json:"truncated,omitempty"`
}

type codeWaitIn struct {
	CellID    string `json:"cell_id"`
	YieldMS   int    `json:"yield_time_ms,omitempty"`
	Terminate bool   `json:"terminate,omitempty"`
}

type codeWaitOut = codeExecuteOut

type codeSearchIn struct {
	Query string `json:"query"`
	Limit int    `json:"limit,omitempty"`
}

type codeSearchOut struct {
	Declarations string `json:"declarations"`
}

func parseExecPragma(code string) (codeExecLimits, string) {
	limits := codeExecLimits{YieldMS: int(codeDefaultYield / time.Millisecond), MaxOutputTokens: 10_000}
	if loc := pragmaLine.FindStringSubmatchIndex(code); len(loc) == 4 {
		_ = json.Unmarshal([]byte(code[loc[2]:loc[3]]), &limits)
		code = code[:loc[0]] + strings.TrimLeft(code[loc[1]:], "\n")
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
	addTool(m, server, cat, "wait", "Wait for a script cell: returns more output, an error, or the final result. Set terminate to stop the cell.", readOnly, func(ctx context.Context, _ *mcp.CallToolRequest, in codeWaitIn) (*mcp.CallToolResult, codeWaitOut, error) {
		return e.handleWait(ctx, in)
	})
	addTool(m, server, cat, "tool_search", "Search agentpack tools by name and description; returns TypeScript declarations.", readOnly, func(ctx context.Context, _ *mcp.CallToolRequest, in codeSearchIn) (*mcp.CallToolResult, codeSearchOut, error) {
		return e.handleSearch(cat, in)
	})
}

func (e *codeEngine) executeDescription(cat *catalog) string {
	var b strings.Builder
	b.WriteString("Run JavaScript that chains agentpack tools. Optional first line: // @exec: {\"yield_time_ms\": N, \"max_output_tokens\": N}. ")
	b.WriteString("Globals: tools.<name>(input) for each catalog tool (not execute, wait, tool_search); tools.sh(cmd|string|object) for shell; ")
	b.WriteString("text(value), console.log, store(key,value), load(key), yield_control(), exit(), setTimeout, clearTimeout. ")
	b.WriteString("Catalog tools:\n")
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
	limits, code := parseExecPragma(in.Code)
	actor, _ := session.ActorFrom(ctx)
	if actor.Chat == "" {
		return nil, codeExecuteOut{}, errors.New("execute is for a chat agent")
	}
	if err := e.reserveCell(actor.Chat); err != nil {
		return nil, codeExecuteOut{}, err
	}
	id, err := newCellID()
	if err != nil {
		e.releaseSlot(actor.Chat)
		return nil, codeExecuteOut{}, err
	}
	cell := newCodeCell(e, id, actor.Chat, ctx, cat, limits, code)
	e.mu.Lock()
	e.cells[id] = cell
	e.byChat[actor.Chat] = append(e.byChat[actor.Chat], id)
	e.mu.Unlock()
	cell.start()
	select {
	case <-ctx.Done():
		cell.stop()
		return toolError(ctx.Err()), cell.snapshot(false), nil
	case snap := <-cell.firstSnap:
		out := snap.out
		if snap.err != nil {
			return toolError(snap.err), out, nil
		}
		return nil, out, nil
	}
}

func (e *codeEngine) handleWait(ctx context.Context, in codeWaitIn) (*mcp.CallToolResult, codeWaitOut, error) {
	e.mu.Lock()
	cell := e.cells[in.CellID]
	e.mu.Unlock()
	if cell == nil {
		return nil, codeExecuteOut{}, errors.New("unknown cell")
	}
	if in.Terminate {
		cell.stop()
		return nil, codeExecuteOut{Output: cell.outputString()}, nil
	}
	yield := codeDefaultYield
	if in.YieldMS > 0 {
		yield = time.Duration(in.YieldMS) * time.Millisecond
	}
	snap, err := cell.wait(ctx, yield)
	if err != nil {
		return toolError(err), codeExecuteOut{}, nil
	}
	return nil, snap, nil
}

func (e *codeEngine) handleSearch(cat *catalog, in codeSearchIn) (*mcp.CallToolResult, codeSearchOut, error) {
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
	for _, entry := range cat.entries {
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

func (e *codeEngine) reserveCell(chat string) error {
	e.mu.Lock()
	defer e.mu.Unlock()
	running := 0
	for _, id := range e.byChat[chat] {
		if c := e.cells[id]; c != nil && c.running() {
			running++
		}
	}
	if running >= codeMaxCellsPerChat {
		return fmt.Errorf("at most %d running cells per chat", codeMaxCellsPerChat)
	}
	return nil
}

func (e *codeEngine) releaseSlot(chat string) {
	e.mu.Lock()
	defer e.mu.Unlock()
	ids := e.byChat[chat]
	if len(ids) == 0 {
		return
	}
	e.byChat[chat] = ids[:len(ids)-1]
}

type codeCell struct {
	e       *codeEngine
	id      string
	chat    string
	callCtx context.Context
	cat     *catalog
	limits  codeExecLimits
	code    string

	mu        sync.Mutex
	output    strings.Builder
	truncated bool
	result    any
	err       error
	line      int
	done      bool
	yielded   bool
	cancel    context.CancelFunc
	runCtx    context.Context
	nested    atomic.Int32
	started   time.Time

	firstSnap chan snap
}

type snap struct {
	out codeExecuteOut
	err error
}

func newCodeCell(e *codeEngine, id, chat string, callCtx context.Context, cat *catalog, limits codeExecLimits, code string) *codeCell {
	return &codeCell{e: e, id: id, chat: chat, callCtx: callCtx, cat: cat, limits: limits, code: code, firstSnap: make(chan snap, 8), started: time.Now()}
}

func (c *codeCell) running() bool {
	c.mu.Lock()
	defer c.mu.Unlock()
	return !c.done && !c.yielded
}

func (c *codeCell) outputString() string {
	c.mu.Lock()
	defer c.mu.Unlock()
	return c.output.String()
}

func (c *codeCell) appendOutput(s string, budget int) {
	c.mu.Lock()
	defer c.mu.Unlock()
	room := budget - c.output.Len()
	if room <= 0 {
		c.truncated = true
		return
	}
	if len(s) > room {
		c.output.WriteString(s[:room])
		c.truncated = true
		return
	}
	c.output.WriteString(s)
}

func (c *codeCell) snapshot(running bool) codeExecuteOut {
	c.mu.Lock()
	defer c.mu.Unlock()
	out := codeExecuteOut{Output: c.output.String(), Truncated: c.truncated}
	if c.err != nil {
		out.Error = c.err.Error()
		out.Line = c.line
		return out
	}
	if running && !c.done {
		out.Running = true
		out.CellID = c.id
		return out
	}
	out.Result = c.result
	return out
}

func (c *codeCell) start() {
	runCtx, cancel := context.WithTimeout(c.callCtx, codeMaxCellLife)
	c.runCtx = runCtx
	c.cancel = cancel
	go func() {
		defer cancel()
		_, event := obs.Start(c.callCtx, "gateway.code_cell", "run")
		start := time.Now()
		err := c.run(runCtx)
		nested := c.nested.Load()
		outcome := "ok"
		if err != nil {
			outcome = "error"
			c.mu.Lock()
			if c.err == nil {
				c.err = err
			}
			c.mu.Unlock()
		}
		event.Set("nested_calls", nested)
		event.Set("duration_ms", time.Since(start).Milliseconds())
		event.Set("outcome", outcome)
		event.End()
		c.publishSnap(false)
	}()
	timer := time.NewTimer(time.Duration(c.limits.YieldMS) * time.Millisecond)
	go func() {
		select {
		case <-runCtx.Done():
		case <-timer.C:
			c.mu.Lock()
			if !c.done {
				c.yielded = true
			}
			c.mu.Unlock()
			c.publishSnap(true)
		}
		timer.Stop()
	}()
}

func (c *codeCell) publishSnap(running bool) {
	select {
	case c.firstSnap <- snap{out: c.snapshot(running)}:
	default:
	}
}

func (c *codeCell) wait(ctx context.Context, timeout time.Duration) (codeExecuteOut, error) {
	deadline := time.NewTimer(timeout)
	defer deadline.Stop()
	for {
		c.mu.Lock()
		done := c.done
		yielded := c.yielded
		c.mu.Unlock()
		if done || !yielded {
			return c.snapshot(false), nil
		}
		select {
		case <-ctx.Done():
			return codeExecuteOut{}, ctx.Err()
		case <-deadline.C:
			return c.snapshot(true), nil
		case <-time.After(20 * time.Millisecond):
		}
	}
}

func (c *codeCell) stop() {
	if c.cancel != nil {
		c.cancel()
	}
	c.mu.Lock()
	c.done = true
	c.mu.Unlock()
}

func (c *codeCell) run(ctx context.Context) error {
	codeModOnce.Do(func() {
		rt, err := qjs.New(qjs.Option{Context: context.Background(), MemoryLimit: 1 << 20})
		if err != nil {
			codeModErr = err
			return
		}
		rt.Close()
	})
	if codeModErr != nil {
		return codeModErr
	}
	rt, err := qjs.New(qjs.Option{Context: ctx, MemoryLimit: codeMemoryBytes, CloseOnContextDone: true})
	if err != nil {
		return err
	}
	defer func() {
		deadline := time.Now().Add(2 * time.Second)
		for c.nested.Load() > 0 && time.Now().Before(deadline) {
			time.Sleep(5 * time.Millisecond)
		}
		rt.Close()
	}()
	jsCtx := rt.Context()
	if err := c.bindGlobals(jsCtx); err != nil {
		return err
	}
	wrapped := "(async () => {\n" + c.code + "\n})()"
	val, err := jsCtx.Eval("cell", qjs.Code(wrapped), qjs.FlagAsync())
	if err != nil {
		c.line = qjsErrorLine(err)
		return err
	}
	if val.IsPromise() {
		val, err = val.Await()
		if err != nil {
			c.line = qjsErrorLine(err)
			return err
		}
	}
	out, err := exportJSValue(val)
	val.Free()
	if err != nil {
		return err
	}
	c.mu.Lock()
	c.result = out
	c.done = true
	c.mu.Unlock()
	return nil
}

func exportJSValue(val *qjs.Value) (any, error) {
	switch {
	case val.IsString():
		return val.String(), nil
	case val.IsBool():
		return val.Bool(), nil
	case val.IsNumber() || val.IsBigInt():
		return val.Float64(), nil
	case val.IsNull() || val.IsUndefined():
		return nil, nil
	default:
		return qjs.ToGoValue(val, map[string]any{})
	}
}

func qjsErrorLine(err error) int {
	msg := err.Error()
	if i := strings.LastIndex(msg, ":"); i >= 0 {
		var line int
		if _, scan := fmt.Sscanf(msg[i+1:], "%d", &line); scan == nil && line > 0 {
			return line
		}
	}
	return 0
}

func (c *codeCell) bindGlobals(jsCtx *qjs.Context) error {
	tools := jsCtx.NewObject()
	for _, entry := range c.cat.entries {
		name := entry.name
		if codeExcluded[name] {
			continue
		}
		entry := entry
		jsCtx.SetAsyncFunc("ap_"+name, func(this *qjs.This) {
			if c.nested.Add(1) > codeMaxPendingCalls {
				this.Promise().Reject(this.Context().NewError(errors.New("too many pending tool calls")))
				c.nested.Add(-1)
				return
			}
			go func() {
				defer c.nested.Add(-1)
				if c.runCtx.Err() != nil {
					return
				}
				var input json.RawMessage
				if len(this.Args()) > 0 {
					raw, err := qjs.ToGoValue(this.Args()[0], map[string]any{})
					if err == nil {
						input, _ = json.Marshal(raw)
					}
				}
				out, err := entry.call(c.callCtx, input)
				if err != nil {
					if c.runCtx.Err() == nil {
						this.Promise().Reject(this.Context().NewError(err))
					}
					return
				}
				if c.runCtx.Err() != nil {
					return
				}
				var decoded any
				_ = json.Unmarshal(out, &decoded)
				v, err := qjs.ToJsValue(this.Context(), decoded)
				if err != nil {
					this.Promise().Reject(this.Context().NewError(err))
					return
				}
				this.Promise().Resolve(v)
			}()
		})
		fn := jsCtx.Global().GetPropertyStr("ap_" + name)
		tools.SetPropertyStr(name, fn)
	}
	jsCtx.SetAsyncFunc("tools_sh", func(this *qjs.This) {
		go func() {
			if c.runCtx.Err() != nil {
				return
			}
			var req network.ExecRequest
			req.Cell = c.id
			if len(this.Args()) > 0 {
				arg := this.Args()[0]
				if arg.IsString() {
					req.Cmd = arg.String()
				} else {
					raw, _ := qjs.ToGoValue(arg, map[string]any{})
					data, _ := json.Marshal(raw)
					_ = json.Unmarshal(data, &req)
				}
			}
			res, err := c.e.m.host.Exec(c.callCtx, c.chat, req)
			if err != nil {
				this.Promise().Reject(this.Context().NewError(err))
				return
			}
			data, _ := json.Marshal(res)
			var decoded any
			_ = json.Unmarshal(data, &decoded)
			v, vErr := qjs.ToJsValue(this.Context(), decoded)
			if vErr != nil {
				this.Promise().Reject(this.Context().NewError(vErr))
				return
			}
			this.Promise().Resolve(v)
		}()
	})
	sh := jsCtx.Global().GetPropertyStr("tools_sh")
	tools.SetPropertyStr("sh", sh)

	jsCtx.Global().SetPropertyStr("tools", tools)
	jsCtx.SetFunc("text", func(this *qjs.This) (*qjs.Value, error) {
		if len(this.Args()) == 0 {
			return this.Context().NewUndefined(), nil
		}
		var s string
		if this.Args()[0].IsString() {
			s = this.Args()[0].String()
		} else {
			raw, _ := qjs.ToGoValue(this.Args()[0], map[string]any{})
			data, _ := json.Marshal(raw)
			s = string(data)
		}
		c.appendOutput(s, codeOutputBudget)
		return this.Context().NewUndefined(), nil
	})
	console := jsCtx.NewObject()
	console.SetPropertyStr("log", jsCtx.Global().GetPropertyStr("text"))
	jsCtx.Global().SetPropertyStr("console", console)

	jsCtx.SetFunc("store", func(this *qjs.This) (*qjs.Value, error) {
		if len(this.Args()) < 2 {
			return this.Context().NewUndefined(), nil
		}
		key := this.Args()[0].String()
		raw, _ := qjs.ToGoValue(this.Args()[1], map[string]any{})
		data, _ := json.Marshal(raw)
		c.e.mu.Lock()
		if c.e.store[c.chat] == nil {
			c.e.store[c.chat] = map[string]json.RawMessage{}
		}
		c.e.store[c.chat][key] = data
		c.e.mu.Unlock()
		return this.Context().NewUndefined(), nil
	})
	jsCtx.SetFunc("load", func(this *qjs.This) (*qjs.Value, error) {
		key := this.Args()[0].String()
		c.e.mu.Lock()
		data := c.e.store[c.chat][key]
		c.e.mu.Unlock()
		if data == nil {
			return this.Context().NewNull(), nil
		}
		var v any
		_ = json.Unmarshal(data, &v)
		return qjs.ToJsValue(this.Context(), v)
	})
	jsCtx.SetFunc("yield_control", func(this *qjs.This) (*qjs.Value, error) {
		c.mu.Lock()
		c.yielded = true
		c.mu.Unlock()
		c.publishSnap(true)
		return this.Context().NewUndefined(), nil
	})
	jsCtx.SetFunc("exit", func(this *qjs.This) (*qjs.Value, error) {
		c.stop()
		return this.Context().NewUndefined(), nil
	})
	var timers sync.Map
	jsCtx.SetFunc("setTimeout", func(this *qjs.This) (*qjs.Value, error) {
		if len(this.Args()) < 2 {
			return this.Context().NewInt32(0), nil
		}
		ms := this.Args()[1].Int64()
		id := time.Now().UnixNano()
		timers.Store(id, true)
		time.AfterFunc(time.Duration(ms)*time.Millisecond, func() {
			if _, ok := timers.LoadAndDelete(id); ok {
				_, _ = this.Args()[0].InvokeJS("call", this.Context().NewNull())
			}
		})
		return this.Context().NewInt64(id), nil
	})
	jsCtx.SetFunc("clearTimeout", func(this *qjs.This) (*qjs.Value, error) {
		if len(this.Args()) > 0 {
			timers.Delete(this.Args()[0].Int64())
		}
		return this.Context().NewUndefined(), nil
	})
	return nil
}

// schemaToTS renders JSON Schema as a TypeScript declare for one tool input.
func schemaToTS(name string, schema *jsonschema.Schema) (string, bool) {
	if schema == nil {
		return fmt.Sprintf("declare function %s(input: unknown): unknown;\n", name), false
	}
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
