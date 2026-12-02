package mcp

import (
	"context"
	"crypto/rand"
	"encoding/base64"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"maps"
	"net/http"
	"regexp"
	"slices"
	"sort"
	"strconv"
	"strings"
	"sync"
	"time"
	"unicode/utf8"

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
	codeLine     = regexp.MustCompile(`cell:(\d+)(?::\d+)?`)
	tsIdentifier = regexp.MustCompile(`^[a-zA-Z_$][a-zA-Z0-9_$]*$`)
)

type codeEngine struct {
	m     *Server
	mu    sync.Mutex
	cells map[string]*codeCell // id -> cell
	// shortcut: the store is lost on restart, persist it when cells must survive restarts
	store      map[string]*codeStore
	storeBytes int
}

func newCodeEngine(m *Server) *codeEngine {
	return &codeEngine{m: m, cells: map[string]*codeCell{}, store: map[string]*codeStore{}}
}

type codeExecLimits struct {
	YieldMS         int `json:"yield_time_ms,omitempty"`
	MaxOutputTokens int `json:"max_output_tokens,omitempty"`
}

type codeExecuteIn struct {
	Code string `json:"code"`
}

type codeExecuteOut struct {
	Message       string `json:"message,omitempty"`
	Cut           string `json:"cut,omitempty"`
	Output        string `json:"output,omitempty"`
	Result        any    `json:"result,omitempty"`
	Error         string `json:"error,omitempty"`
	Line          int    `json:"line,omitempty"`
	Running       bool   `json:"running,omitempty"`
	CellID        string `json:"cell_id"`
	Truncated     bool   `json:"truncated,omitempty"`
	images        []mcp.Content
	resultBytes   int
	errorCutBytes int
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
	b.WriteString("Call catalog tools as tools.<name>(input). Use tool_search for full declarations and connected names like tools.mcp__server__tool. ")
	b.WriteString("text(value), image({image_url}), notify(value), store(key,value), load(key), yield_control(), exit(), ALL_TOOLS, setTimeout, clearTimeout. ")
	b.WriteString("When a cell is still running, call wait_cell with its cell_id. Catalog tools:\n")
	for _, entry := range codeTools(cat) {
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
	return codeImageContent(out), out, nil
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
	return codeImageContent(out), out, err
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
	tools, err := e.m.host.CodeMCPTools(ctx)
	if err != nil {
		return nil, codeSearchOut{}, err
	}
	entries := codeTools(cat)
	for _, tool := range tools {
		var input *jsonschema.Schema
		if raw, err := json.Marshal(tool.InputSchema); err == nil {
			_ = json.Unmarshal(raw, &input)
		}
		entries = append(entries, toolCatalogEntry{name: tool.Name, description: tool.Description, input: input})
	}
	var hits []scored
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
		ts, truncated := schemaToTS(hit.entry.name, hit.entry.input, hit.entry.output)
		if truncated {
			ts += codeTypeCut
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

	mu         sync.Mutex
	waiters    int
	resume     chan struct{}
	output     strings.Builder
	produced   int
	images     []codeImage
	imageBytes int
	result     codeExecuteOut
	expiry     *time.Timer // nil once the final result has been taken

	// Only the VM goroutine updates the nested call count.
	nested int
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
	c.output.WriteString(s[:min(len(s), codeOutputBudget-c.output.Len()-c.imageBytes)])
}

type codeImage struct {
	content *mcp.ImageContent
	size    int
}

func (c *codeCell) appendImage(url string) error {
	header, data, ok := strings.Cut(url, ",")
	mime, okMime := strings.CutPrefix(header, "data:")
	mime, okEncoding := strings.CutSuffix(mime, ";base64")
	if !ok || !okMime || !okEncoding || len(data) > codeOutputBudget {
		return errors.New("image expects a base64 data URL within the output limit")
	}
	switch mime {
	case "image/png", "image/jpeg", "image/gif", "image/webp":
	default:
		return errors.New("unsupported image MIME type")
	}
	decoded, err := base64.StdEncoding.DecodeString(data)
	if err != nil || http.DetectContentType(decoded) != mime {
		return errors.New("image data does not match its MIME type")
	}
	c.mu.Lock()
	defer c.mu.Unlock()
	size := len(data) + 64 // Include the MCP content envelope.
	c.produced += size
	if c.produced <= codeOutputBudget {
		c.images = append(c.images, codeImage{content: &mcp.ImageContent{Data: decoded, MIMEType: mime}, size: size})
		c.imageBytes += size
	}
	return nil
}

func codeImageContent(out codeExecuteOut) *mcp.CallToolResult {
	if len(out.images) == 0 {
		return nil
	}
	data, _ := json.Marshal(out)
	content := append([]mcp.Content{&mcp.TextContent{Text: string(data)}}, out.images...)
	return &mcp.CallToolResult{Content: content}
}

func (c *codeCell) takeOutput(out *codeExecuteOut, tokens int) {
	budget := min(tokens, codeOutputBudget/4) * 4
	raw, produced := c.output.String(), c.produced+out.errorCutBytes
	if out.Error != "" {
		keep := codeTextPrefix(out.Error, budget)
		produced += len(out.Error) - keep
		out.Error = out.Error[:keep]
		budget -= keep
	}
	if out.resultBytes > budget {
		produced += out.resultBytes
		out.Result = nil
	} else {
		budget -= out.resultBytes
	}
	for _, image := range c.images {
		if image.size > budget {
			break
		}
		out.images = append(out.images, image.content)
		budget -= image.size
		produced -= image.size
	}
	c.images = nil
	c.imageBytes = 0
	c.output.Reset()
	c.produced = 0

	if produced <= budget {
		out.Output = raw
		return
	}
	out.Truncated = true
	keep := min(budget, len(raw))
	for {
		keep = codeTextPrefix(raw, keep)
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

func codeTextPrefix(s string, budget int) int {
	end := min(len(s), budget)
	for end > 0 {
		if r, size := utf8.DecodeLastRuneInString(s[:end]); r != utf8.RuneError || size > 1 {
			break
		}
		end--
	}
	return end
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
	c.cancel()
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
	} else if len(out.Error) > codeOutputBudget {
		end := codeTextPrefix(out.Error, codeOutputBudget)
		out.errorCutBytes = len(out.Error) - end
		out.Error = strings.Clone(out.Error[:end])
	}
	return out
}

type codeShellInput struct {
	Cmd       string `json:"cmd"`
	Cwd       string `json:"cwd,omitempty"`
	TimeoutMS int    `json:"timeout_ms,omitempty"`
	Node      string `json:"node,omitempty"`
}

const codeShellDescription = "Run a shell command through the chat's worker"

func codeTools(cat *catalog) []toolCatalogEntry {
	sh := toolCatalogEntry{
		name: "sh", description: codeShellDescription,
		input: &jsonschema.Schema{AnyOf: []*jsonschema.Schema{
			{Type: "string"}, schemaFor[codeShellInput](),
		}},
		output: schemaFor[network.ExecResult](),
	}
	return slices.Concat(cat.entries, []toolCatalogEntry{sh})
}

func (c *codeCell) callLoggedTool(ctx context.Context, name string, input json.RawMessage, call func(context.Context, json.RawMessage) (json.RawMessage, error)) (json.RawMessage, error) {
	finish := c.e.m.host.BeginCellTool(ctx, c.chat, network.CellToolStart{Cell: c.id, Title: name, Input: input})
	out, err := call(ctx, input)
	if finish != nil {
		finish(out, err)
	}
	return out, err
}

func (c *codeCell) callShell(ctx context.Context, data json.RawMessage) (json.RawMessage, error) {
	var input codeShellInput
	var err error
	if len(data) > 0 && data[0] == '"' {
		err = json.Unmarshal(data, &input.Cmd)
	} else {
		err = json.Unmarshal(data, &input)
	}
	if err != nil {
		if finish := c.e.m.host.BeginCellTool(ctx, c.chat, network.CellToolStart{Cell: c.id, Title: "sh", Input: data}); finish != nil {
			finish(nil, err)
		}
		return nil, err
	}
	req := network.ExecRequest{Cmd: input.Cmd, Cwd: input.Cwd, TimeoutMS: input.TimeoutMS, Node: input.Node, Cell: c.id}
	out, err := c.e.m.host.Exec(ctx, c.chat, req)
	if err != nil {
		return nil, err
	}
	return json.Marshal(out)
}

func (c *codeCell) yieldOutput() {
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
}

const codeTypeCut = "// …declaration truncated to 16 KiB\n"

func schemaToTS(name string, input, output *jsonschema.Schema) (string, bool) {
	if len(name)+len(codeTypeCut)+64 > codeTSTypeBudget {
		return "", true
	}
	args, argsCut := renderTSType(input, 0)
	result, resultCut := renderTSType(output, 0)
	declaration := fmt.Sprintf("declare function %s(input: %s): Promise<%s>;\n", name, args, result)
	if len(declaration)+len(codeTypeCut) > codeTSTypeBudget {
		return fmt.Sprintf("declare function %s(input: unknown): Promise<unknown>;\n", name), true
	}
	return declaration, argsCut || resultCut
}

func renderTSType(schema *jsonschema.Schema, depth int) (string, bool) {
	if schema == nil || depth > 12 {
		return "unknown", false
	}
	if len(schema.Enum) > 0 {
		var values strings.Builder
		for i, value := range schema.Enum {
			data, err := json.Marshal(value)
			if err != nil || len(data) == 0 || data[0] == '{' || data[0] == '[' {
				return "unknown", false
			}
			if values.Len()+len(data)+3 > codeTSTypeBudget {
				return "unknown", true
			}
			if i != 0 {
				values.WriteString(" | ")
			}
			values.Write(data)
		}
		return values.String(), false
	}
	if len(schema.AnyOf) > 0 {
		var choices strings.Builder
		truncated := false
		for i, option := range schema.AnyOf {
			ts, cut := renderTSType(option, depth+1)
			if choices.Len()+len(ts)+3 > codeTSTypeBudget {
				return "unknown", true
			}
			if i != 0 {
				choices.WriteString(" | ")
			}
			choices.WriteString(ts)
			truncated = truncated || cut
		}
		return choices.String(), truncated
	}
	kind := schema.Type
	if len(schema.Types) > 0 {
		if len(schema.Types) != 1 {
			return "unknown", false
		}
		kind = schema.Types[0]
	}
	if kind == "" && len(schema.Properties) > 0 {
		kind = "object"
	}
	switch kind {
	case "object":
		if len(schema.Properties) == 0 {
			return "Record<string, unknown>", false
		}
		var fields strings.Builder
		fields.WriteString("{\n")
		truncated := false
		for _, k := range slices.Sorted(maps.Keys(schema.Properties)) {
			prop := schema.Properties[k]
			ts, cut := renderTSType(prop, depth+1)
			truncated = truncated || cut
			opt := ""
			if !slices.Contains(schema.Required, k) {
				opt = "?"
			}
			description := ""
			if prop != nil {
				description = prop.Description
			}
			if fields.Len()+len(k)+len(ts)+len(description)+20 > codeTSTypeBudget {
				return "unknown", true
			}
			if description != "" {
				fmt.Fprintf(&fields, "  /** %s */\n", strings.ReplaceAll(description, "*/", ""))
			}
			if !tsIdentifier.MatchString(k) {
				encoded, _ := json.Marshal(k)
				k = string(encoded)
			}
			fmt.Fprintf(&fields, "  %s%s: %s;\n", k, opt, ts)
		}
		fields.WriteByte('}')
		return fields.String(), truncated
	case "array":
		inner, cut := renderTSType(schema.Items, depth+1)
		if strings.Contains(inner, " | ") {
			inner = "(" + inner + ")"
		}
		return inner + "[]", cut
	case "integer", "number":
		return "number", false
	case "string", "boolean", "null":
		return kind, false
	default:
		return "unknown", false
	}
}
