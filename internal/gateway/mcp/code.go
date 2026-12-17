package mcp

import (
	"bytes"
	"cmp"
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
	"github.com/olegpustovit/agentpack/internal/acp"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/session"
)

const (
	codeCellRetention = 10 * time.Minute
	codeDefaultYield  = 10 * time.Second
	codeMaxCellLife   = 30 * time.Minute
	// One wait returns before MCP clients give up on a tool call (Cursor and Codex: about 60 s).
	codeMaxYield        = 40 * time.Second
	codeOutputBudget    = 40 << 10
	codeImageBudget     = 640 << 10 // Leaves room for base64, text and JSON below the MCP result limit.
	codeMaxCellsPerChat = 4
	codeMaxPendingCalls = 1024
	codeTSTypeBudget    = 16 << 10
	codeSourceLimit     = 128 << 10 // Leave room for JSON escaping in model tool-call history.
)

var (
	codeExcluded = map[string]bool{"execute": true, "wait_cell": true}
	pragmaLine   = regexp.MustCompile(`^[ \t]*//[ \t]*@exec:[ \t]*(\{.*\})[ \t\r]*$`)
	codeLine     = regexp.MustCompile(`cell:(\d+)(?::\d+)?`)
	tsIdentifier = regexp.MustCompile(`^[a-zA-Z_$][a-zA-Z0-9_$]*$`)
)

type codeEngine struct {
	quickJSNG bool
	m         *Server
	mu        sync.Mutex
	cells     map[string]*codeCell // id -> cell
	// shortcut: the store is lost on restart, persist it when cells must survive restarts
	store      map[string]*codeStore
	storeBytes int
}

// codeInstructions reach the agent's system prompt, so a chat without its own shell knows where it went.
const codeInstructions = "execute is how you act: it runs JavaScript in which every tool is a function, tools.<name>(input). There is no separate shell or file tool. " +
	"Keep execute scripts and apply_patch inputs within 128 KiB. For larger edits, use smaller chunks or read and process files on disk. " +
	"tools.sh(cmd) runs a shell command and returns {exit_code, stdout, stderr}. tools.read(path) returns a file's text, tools.write({path, content}) replaces a file, " +
	"tools.edit({path, old, new}) replaces exact text, and tools.apply_patch(patch) applies a patch in apply_patch format. Each takes cwd and node to act in another folder or on another machine. " +
	"agentpack tools (run_helper, send_message, reply, tasks, wait, list_sessions, show and the rest) and connected MCP tools are functions there too. " +
	"Every execute call is a model round trip, so do a whole step in one script: read the files you need, run independent calls together with Promise.all, " +
	"chain the next step on their results (for example edit, then run the tests), and return only the lines you need. " +
	"To delegate, give each helper a short task name and a full prompt. Start them with Promise.all(jobs.map(({name, prompt}) => tools.run_helper({name, prompt}))) and get their replies with await answers(started). " +
	"To point the person at an existing chat, find it with list_sessions, which lists only chats they may open, and write [its name](/sessions/<node_id>/<id>) on a line of its own in your reply: the app shows that chat's card and opens it on its machine. " +
	"A reference only links; read a chat with read_conversation, and message it with send_message only when asked. " + appInstructions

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

var errUnknownCell = errors.New("unknown cell: a finished cell's result is kept for 10 minutes, only for the chat that ran it, and not across gateway restarts; run the script again")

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
	// Untyped results: Claude Code gives the model structured content over text, and only the
	// text avoids escaping every command log a second time.
	addTool(m, server, cat, "execute", desc, mutating, func(ctx context.Context, _ *mcp.CallToolRequest, in codeExecuteIn) (*mcp.CallToolResult, any, error) {
		result, _, err := e.handleExecute(ctx, cat, in)
		return result, nil, err
	})
	addTool(m, server, cat, "wait_cell", "Wait for a script cell by cell_id. Returns new output, an error, or the final result. Set terminate to stop the cell. max_output_tokens defaults to the execute budget.", mutating, func(ctx context.Context, _ *mcp.CallToolRequest, in codeWaitIn) (*mcp.CallToolResult, any, error) {
		result, _, err := e.handleWait(ctx, in)
		return result, nil, err
	})
	addTool(m, server, cat, "tool_search", "Search agentpack and connected MCP tools by name and description; returns TypeScript declarations.", readOnly, func(ctx context.Context, _ *mcp.CallToolRequest, in codeSearchIn) (*mcp.CallToolResult, codeSearchOut, error) {
		return e.handleSearch(ctx, cat, in)
	})
}

func (e *codeEngine) executeDescription(cat *catalog) string {
	var b strings.Builder
	b.WriteString("Run JavaScript that chains agentpack and connected MCP tools. Optional first line: // @exec: {\"yield_time_ms\": N, \"max_output_tokens\": N}. ")
	b.WriteString("Code is limited to 128 KiB. Split larger changes into smaller chunks or work with files on disk. ")
	b.WriteString("Call catalog tools as tools.<name>(input). Use tool_search for full declarations and connected names like tools.mcp__server__tool. ")
	b.WriteString("text(value), image({image_url}) with up to 640 KiB of image bytes per response, notify(value), store(key,value), load(key), yield_control(), exit(), ALL_TOOLS, setTimeout, clearTimeout. ")
	b.WriteString("await answers(tasks) waits for run_helper or send_message tasks (their results or task IDs) and returns [{task_id, state, result}]; each answer it returns is not sent to this chat again. A cell yields after at most 40 s: call wait_cell with its cell_id. ")
	b.WriteString("When a cell is still running, call wait_cell with its cell_id. Catalog tools:\n")
	for _, entry := range codeTools(cat) {
		if codeExcluded[entry.name] {
			continue
		}
		fmt.Fprintf(&b, "- %s(%s): %s.\n", entry.name, inputKeys(entry.input), toolSummary(entry.description))
	}
	return b.String()
}

func toolSummary(description string) string {
	line, _, _ := strings.Cut(strings.TrimSpace(description), "\n")
	sentence, _, _ := strings.Cut(line, ". ")
	return strings.TrimSuffix(sentence, ".")
}

// codeListedConnected bounds how many connected tools execute's description lists; tool_search
// finds the rest.
const codeListedConnected = 60

// listConnected adds the chat's connected MCP tools to execute's description when the agent
// lists tools, as the agent would have listed those servers' tools itself, so a script can call
// one without a tool_search first. The server is shared, so this is per request.
func (e *codeEngine) listConnected(next mcp.MethodHandler) mcp.MethodHandler {
	return func(ctx context.Context, method string, request mcp.Request) (mcp.Result, error) {
		result, err := next(ctx, method, request)
		list, ok := result.(*mcp.ListToolsResult)
		if actor, _ := session.ActorFrom(ctx); err != nil || !ok || actor.Chat == "" {
			return result, err
		}
		connected, err := e.m.host.CodeMCPTools(ctx)
		if err != nil || len(connected) == 0 {
			return result, nil
		}
		slices.SortFunc(connected, func(a, b *mcp.Tool) int { return strings.Compare(a.Name, b.Name) })
		var b strings.Builder
		b.WriteString("Connected MCP tools (each returns its structured result, or its text as a string):\n")
		for i, tool := range connected {
			if i == codeListedConnected {
				fmt.Fprintf(&b, "- and %d more; find them with tool_search.\n", len(connected)-i)
				break
			}
			var input *jsonschema.Schema
			if raw, err := json.Marshal(tool.InputSchema); err == nil {
				_ = json.Unmarshal(raw, &input)
			}
			fmt.Fprintf(&b, "- %s(%s): %s.\n", tool.Name, inputKeys(input), toolSummary(tool.Description))
		}
		tools := slices.Clone(list.Tools)
		for i, tool := range tools {
			if tool.Name == "execute" {
				listed := *tool
				listed.Description += b.String()
				tools[i] = &listed
			}
		}
		copied := *list
		copied.Tools = tools
		return &copied, nil
	}
}

// inputKeys renders a tool's input as {required, optional?}, or string | {…} when it also takes a
// string, so a script can call a tool without first looking up its declaration.
func inputKeys(schema *jsonschema.Schema) string {
	text := ""
	for _, option := range schemaOptions(schema) {
		if option.Type == "string" {
			text = "string | "
			continue
		}
		var keys []string
		for _, name := range slices.Sorted(maps.Keys(option.Properties)) {
			if slices.Contains(option.Required, name) {
				keys = append([]string{name}, keys...)
			} else if !strings.HasPrefix(option.Properties[name].Description, "Alias of") {
				keys = append(keys, name+"?")
			}
		}
		return text + "{" + strings.Join(keys, ", ") + "}"
	}
	return strings.TrimSuffix(text, " | ")
}

func schemaOptions(schema *jsonschema.Schema) []*jsonschema.Schema {
	if schema == nil {
		return nil
	}
	if len(schema.AnyOf) > 0 {
		return schema.AnyOf
	}
	return []*jsonschema.Schema{schema}
}

func (e *codeEngine) handleExecute(ctx context.Context, cat *catalog, in codeExecuteIn) (*mcp.CallToolResult, codeExecuteOut, error) {
	actor, _ := session.ActorFrom(ctx)
	if actor.Chat == "" {
		return nil, codeExecuteOut{}, errors.New("execute is for a chat agent")
	}
	if len(in.Code) > codeSourceLimit {
		return nil, codeExecuteOut{}, errors.New("execute code exceeds 128 KiB; split it into smaller chunks or work with files on disk")
	}
	limits, code := parseExecPragma(in.Code)
	id, err := newCellID()
	if err != nil {
		return nil, codeExecuteOut{}, err
	}
	runCtx, cancel := context.WithTimeout(context.WithoutCancel(ctx), codeMaxCellLife)
	cell := &codeCell{
		e: e, id: id, logID: id, chat: actor.Chat, ctx: runCtx, cancel: cancel,
		maxOutputTokens: limits.MaxOutputTokens, done: make(chan struct{}), yield: make(chan struct{}, 1), waiters: 1, started: time.Now(),
	}
	if err := e.reserveCell(cell); err != nil {
		cancel()
		return nil, codeExecuteOut{}, err
	}
	if e.m.host.LogCellScript(ctx, cell.chat, network.CellScriptUpdate{CellID: id, Code: &in.Code}) {
		cell.logID = acp.ScriptCallPrefix + id
	}
	go cell.start(cat, code)

	out, err := cell.wait(ctx, limits, false)
	if err != nil {
		cancel() // The caller never received the cell ID.
		return nil, codeExecuteOut{}, err
	}
	return codeContent(out), out, nil
}

func (e *codeEngine) handleWait(ctx context.Context, in codeWaitIn) (*mcp.CallToolResult, codeExecuteOut, error) {
	actor, _ := session.ActorFrom(ctx)
	e.mu.Lock()
	cell := e.cells[in.CellID]
	e.mu.Unlock()
	if cell == nil || cell.chat != actor.Chat {
		return nil, codeExecuteOut{}, errUnknownCell
	}
	cell.mu.Lock()
	cell.waiters++
	cell.mu.Unlock()
	out, err := cell.wait(ctx, in.codeExecLimits, in.Terminate)
	return codeContent(out), out, err
}

func (e *codeEngine) handleSearch(ctx context.Context, cat *catalog, in codeSearchIn) (*mcp.CallToolResult, codeSearchOut, error) {
	limit := in.Limit
	if limit <= 0 {
		limit = 10
	}
	terms := strings.Fields(strings.ToLower(in.Query))
	for i, term := range terms {
		terms[i] = strings.TrimPrefix(term, "tools.")
	}
	query := strings.Join(terms, " ")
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
		name := strings.ToLower(entry.name)
		text := name + " " + strings.ToLower(entry.description)
		score := 0
		if name == query {
			score++
		}
		for _, term := range terms {
			if strings.Contains(name, term) {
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
		ts, truncated := schemaToTS(hit.entry.name, hit.entry.description, hit.entry.input, hit.entry.output)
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
	id, logID, chat string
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
	images     []mcp.Content
	imageBytes int
	result     codeExecuteOut
	expiry     *time.Timer
	// final is the finished cell's response, repeated to every later wait until expiry.
	final *codeExecuteOut

	// Only the VM goroutine updates the nested call count.
	nested int

	// started and inflight give a running cell's progress: how long it has run and what it waits on.
	started  time.Time
	inflight map[int]codeInflight
	lastCall int
}

type codeInflight struct {
	title   string
	started time.Time
}

// track records a nested call as in flight until the returned func runs.
func (c *codeCell) track(title string) func() {
	c.mu.Lock()
	defer c.mu.Unlock()
	c.lastCall++
	id := c.lastCall
	if c.inflight == nil {
		c.inflight = map[int]codeInflight{}
	}
	c.inflight[id] = codeInflight{title: title, started: time.Now()}
	return func() {
		c.mu.Lock()
		delete(c.inflight, id)
		c.mu.Unlock()
	}
}

// progress is the running reply: elapsed time and the oldest call still in flight. Callers hold c.mu.
func (c *codeCell) progress(now time.Time) string {
	msg := fmt.Sprintf("Script running for %s with cell ID %s.", now.Sub(c.started).Round(time.Second), c.id)
	var oldest *codeInflight
	for _, call := range c.inflight {
		if oldest == nil || call.started.Before(oldest.started) {
			oldest = &call
		}
	}
	if oldest != nil {
		title := oldest.title
		if len(title) > 120 {
			title = title[:120] + "…"
		}
		more := ""
		if n := len(c.inflight) - 1; n > 0 {
			more = fmt.Sprintf(" and %d more", n)
		}
		msg += fmt.Sprintf(" Waiting on %s (%s)%s.", title, now.Sub(oldest.started).Round(time.Second), more)
	}
	return msg + " Call wait_cell with this cell_id."
}

func (c *codeCell) finished() bool {
	select {
	case <-c.done:
		return true
	default:
		return false
	}
}

// appendText starts a text() value on its own line when the output so far ends mid-line.
func (c *codeCell) appendText(s string) {
	c.mu.Lock()
	if out := c.output.String(); out != "" && s != "" && !strings.HasSuffix(out, "\n") && !strings.HasPrefix(s, "\n") {
		s = "\n" + s
	}
	c.mu.Unlock()
	c.appendOutput(s)
}

func (c *codeCell) appendOutput(s string) {
	c.mu.Lock()
	defer c.mu.Unlock()
	c.produced += len(s)
	c.output.WriteString(s[:min(len(s), codeOutputBudget-c.output.Len())])
}

// appendImage takes a base64 data URL or bare base64, as the base64 command prints it (wrapped
// lines included). The bytes decide the type: agents often label a JPEG as PNG.
func (c *codeCell) appendImage(url string) error {
	data := url
	if header, rest, ok := strings.Cut(url, ","); ok && strings.HasPrefix(header, "data:") {
		data = rest
	}
	data = strings.Join(strings.Fields(data), "")
	if len(data) > base64.StdEncoding.EncodedLen(codeImageBudget) {
		return errors.New("image output exceeds 640 KiB per response")
	}
	decoded, err := base64.StdEncoding.DecodeString(data)
	if err != nil {
		return errors.New("image expects base64 image bytes or a base64 data URL")
	}
	mime := http.DetectContentType(decoded)
	switch mime {
	case "image/png", "image/jpeg", "image/gif", "image/webp":
	default:
		return errors.New("image data is not PNG, JPEG, GIF or WebP")
	}
	c.mu.Lock()
	defer c.mu.Unlock()
	size := len(decoded) + 64 // Bound overhead from many small images, too.
	if size > codeImageBudget-c.imageBytes {
		return errors.New("image output exceeds 640 KiB per response")
	}
	c.images = append(c.images, &mcp.ImageContent{Data: decoded, MIMEType: mime})
	c.imageBytes += size
	return nil
}

// codeContent is what the agent reads: script output and result as plain text, because a JSON
// envelope escaped every newline and quote of a command's log once more.
func codeContent(out codeExecuteOut) *mcp.CallToolResult {
	var parts []string
	add := func(s string) {
		if s = strings.TrimRight(s, "\n"); s != "" {
			parts = append(parts, s)
		}
	}
	add(out.Output)
	add(out.Cut)
	if text, ok := out.Result.(string); ok {
		add(text)
	} else if out.Result != nil {
		data, _ := json.Marshal(out.Result)
		add(string(data))
	}
	if out.Error != "" {
		// A thrown Error already reads "Error: …"; one prefix is enough.
		message := strings.TrimPrefix(out.Error, "Error: ")
		if out.Line > 0 {
			add(fmt.Sprintf("Error at line %d: %s", out.Line, message))
		} else {
			add("Error: " + message)
		}
	}
	add(out.Message)
	if len(parts) == 0 {
		parts = []string{"(no output)"}
	}
	content := append([]mcp.Content{&mcp.TextContent{Text: strings.Join(parts, "\n")}}, out.images...)
	return &mcp.CallToolResult{Content: content}
}

func (c *codeCell) readOutput(out *codeExecuteOut, tokens int) {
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
	out.images = append(out.images, c.images...)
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

func (c *codeCell) takeOutput(out *codeExecuteOut, tokens int) {
	c.readOutput(out, tokens)
	c.images, c.imageBytes, c.produced = nil, 0, 0
	c.output.Reset()
}

// logResult snapshots the unread output for the conversation without consuming the MCP response.
func (c *codeCell) logResult(out codeExecuteOut) {
	if !strings.HasPrefix(c.logID, acp.ScriptCallPrefix) {
		return
	}
	out.CellID, out.Message = c.id, ""
	c.readOutput(&out, codeOutputBudget/4)
	result, err := json.Marshal(out)
	if err != nil {
		return // Script returns are already JSON from the VM.
	}
	update := network.CellScriptUpdate{CellID: c.id, Result: result}
	for _, content := range out.images {
		image := content.(*mcp.ImageContent)
		update.Images = append(update.Images, network.CellScriptImage{Data: image.Data, MIMEType: image.MIMEType})
	}
	c.e.m.host.LogCellScript(c.ctx, c.chat, update)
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
			delay = time.Duration(min(limits.YieldMS, int(codeMaxYield/time.Millisecond))) * time.Millisecond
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
	if c.final != nil {
		return *c.final, nil
	}
	if c.finished() {
		out = c.result
		if terminate && strings.Contains(out.Error, context.Canceled.Error()) {
			out.Error, out.Line = "Stopped by wait_cell terminate", 0
		}
	} else {
		out.Running = true
		out.Message = c.progress(time.Now())
		if c.produced > 0 || len(c.images) > 0 {
			c.logResult(out)
		}
	}
	out.CellID = c.id
	tokens := limits.MaxOutputTokens
	if tokens <= 0 {
		tokens = c.maxOutputTokens
	}
	c.takeOutput(&out, tokens)
	if c.finished() {
		final := out
		c.final = &final
	}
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
	c.logResult(out)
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
	Cmd                   string `json:"cmd"`
	Cwd                   string `json:"cwd,omitempty"`
	TimeoutMS             int    `json:"timeout_ms,omitempty"`
	Node                  string `json:"node,omitempty"`
	RequireCompleteOutput bool   `json:"require_complete_output,omitempty" jsonschema:"Fail if the shell output was truncated. Use for exact data such as base64."`
}

// codeShellOut is sh's result for scripts: network.ExecResult without Output, which repeats
// stdout and stderr and doubled every command's tokens when a script returned the result.
type codeShellOut struct {
	ExitCode  int    `json:"exit_code"`
	Stdout    string `json:"stdout"`
	Stderr    string `json:"stderr"`
	Truncated bool   `json:"truncated"`
	Warning   string `json:"warning,omitempty"`
}

const codeShellDescription = "Run a shell command through the chat's worker, in the chat folder unless cwd; returns {exit_code, stdout, stderr, truncated, warning?}. Use require_complete_output=true for exact data such as base64, and read large files in chunks."

func codeTools(cat *catalog) []toolCatalogEntry {
	sh := toolCatalogEntry{
		name: "sh", description: codeShellDescription,
		input: &jsonschema.Schema{AnyOf: []*jsonschema.Schema{
			{Type: "string"}, schemaFor[codeShellInput](),
		}},
		output: schemaFor[codeShellOut](),
	}
	entries := slices.Concat(cat.entries, []toolCatalogEntry{sh})
	all := schemaFor[codeFileInput]()
	for _, tool := range codeFileTools {
		// Each tool lists only its own keys; the decoder also takes the other tools' aliases.
		input := &jsonschema.Schema{Type: "object", Properties: map[string]*jsonschema.Schema{}, Required: tool.required}
		for _, key := range slices.Concat(tool.required, tool.optional, []string{"cwd", "node"}) {
			input.Properties[key] = all.Properties[key]
		}
		if tool.op == "read" || tool.op == "patch" {
			input = &jsonschema.Schema{AnyOf: []*jsonschema.Schema{{Type: "string"}, input}}
		}
		entries = append(entries, toolCatalogEntry{name: tool.name, description: tool.description, input: input, output: &jsonschema.Schema{Type: "string"}})
	}
	return entries
}

// codeFileTools replace the agent's own file tools inside scripts, the same in every harness. A
// string argument is read's path or apply_patch's patch.
var codeFileTools = []struct {
	name, op, description string
	required, optional    []string
}{
	{"read", "read", "Read a text file; offset and limit count lines", nil, []string{"path", "offset", "limit"}},
	{"write", "write", "Create or replace a file", []string{"path", "content"}, nil},
	{"edit", "edit", "Replace exact text in a file; old must occur once unless replace_all", []string{"path", "old", "new"}, []string{"replace_all"}},
	{"apply_patch", "patch", `Apply a patch in apply_patch format: "*** Begin Patch\n*** Update File: path\n@@\n-old line\n+new line\n*** End Patch", with Add File and Delete File sections`, nil, []string{"patch"}},
}

// codeFileInput is every file tool's input; the aliases are the names Claude's and Codex's own
// tools use, which models reach for first.
type codeFileInput struct {
	Path       string `json:"path,omitempty"`
	Content    string `json:"content,omitempty"`
	Old        string `json:"old,omitempty"`
	New        string `json:"new,omitempty"`
	ReplaceAll bool   `json:"replace_all,omitempty"`
	Offset     int    `json:"offset,omitempty"`
	Limit      int    `json:"limit,omitempty"`
	Patch      string `json:"patch,omitempty"`
	Cwd        string `json:"cwd,omitempty"`
	Node       string `json:"node,omitempty"`
	FilePath   string `json:"file_path,omitempty" jsonschema:"Alias of path."`
	OldString  string `json:"old_string,omitempty" jsonschema:"Alias of old."`
	NewString  string `json:"new_string,omitempty" jsonschema:"Alias of new."`
	Input      string `json:"input,omitempty" jsonschema:"Alias of patch."`
}

// callFile runs file tool op through the chat's worker, or on input.node, like sh.
func (c *codeCell) callFile(op string) func(context.Context, json.RawMessage) (json.RawMessage, error) {
	return func(ctx context.Context, data json.RawMessage) (json.RawMessage, error) {
		var in codeFileInput
		var err error
		if len(data) > 0 && data[0] == '"' {
			var text string
			err = json.Unmarshal(data, &text)
			if op == "patch" {
				in.Patch = text
			} else {
				in.Path = text
			}
		} else {
			decoder := json.NewDecoder(bytes.NewReader(data))
			decoder.DisallowUnknownFields()
			err = decoder.Decode(&in)
		}
		file := network.FileOp{
			Op: op, Path: cmp.Or(in.Path, in.FilePath), Content: in.Content, Old: cmp.Or(in.Old, in.OldString),
			New: cmp.Or(in.New, in.NewString), ReplaceAll: in.ReplaceAll, Offset: in.Offset, Limit: in.Limit, Patch: cmp.Or(in.Patch, in.Input),
		}
		if err != nil {
			if finish := c.e.m.host.BeginCellTool(ctx, c.chat, network.CellToolStart{Cell: c.logID, Title: file.Title(), Input: data}); finish != nil {
				finish(nil, err)
			}
			return nil, err
		}
		if len(file.Patch) > codeSourceLimit {
			return nil, errors.New("apply_patch input exceeds 128 KiB; split the patch into smaller chunks or work with files on disk")
		}
		done := c.track(file.Title())
		out, err := c.e.m.host.Exec(ctx, c.chat, network.ExecRequest{Cmd: file.Title(), Cwd: in.Cwd, Node: in.Node, Cell: c.logID, File: &file})
		done()
		if err != nil {
			return nil, err
		}
		return json.Marshal(out.Stdout)
	}
}

func (c *codeCell) callLoggedTool(ctx context.Context, name string, input json.RawMessage, call func(context.Context, json.RawMessage) (json.RawMessage, error)) (json.RawMessage, error) {
	logInput, _ := appToolActivity(name, input, nil)
	finish := c.e.m.host.BeginCellTool(ctx, c.chat, network.CellToolStart{Cell: c.logID, Title: name, Input: logInput})
	done := c.track(name)
	out, err := call(ctx, input)
	done()
	if finish != nil {
		_, logOutput := appToolActivity(name, input, out)
		if isAppTool(name) && err != nil {
			finish(logOutput, errors.New("App tool failed"))
		} else {
			finish(logOutput, err)
		}
	}
	return out, err
}

func (c *codeCell) callShell(ctx context.Context, data json.RawMessage) (json.RawMessage, error) {
	var input struct {
		codeShellInput
		// Command is Bash's name for cmd. Every measured model reached for it first.
		Command string `json:"command,omitempty"`
	}
	var err error
	if len(data) > 0 && data[0] == '"' {
		err = json.Unmarshal(data, &input.Cmd)
	} else {
		// Any other misnamed key must fail loudly, not run an empty command.
		decoder := json.NewDecoder(bytes.NewReader(data))
		decoder.DisallowUnknownFields()
		err = decoder.Decode(&input)
	}
	if input.Cmd == "" {
		input.Cmd = input.Command
	}
	if err == nil && strings.TrimSpace(input.Cmd) == "" {
		err = errors.New(`sh needs a command: tools.sh("go test ./...") or tools.sh({cmd: "go test ./..."})`)
	}
	if err != nil {
		if finish := c.e.m.host.BeginCellTool(ctx, c.chat, network.CellToolStart{Cell: c.logID, Title: "sh", Input: data}); finish != nil {
			finish(nil, err)
		}
		return nil, err
	}
	req := network.ExecRequest{Cmd: input.Cmd, Cwd: input.Cwd, TimeoutMS: input.TimeoutMS, Node: input.Node, Cell: c.logID}
	done := c.track("sh " + input.Cmd)
	out, err := c.e.m.host.Exec(ctx, c.chat, req)
	done()
	if err != nil {
		return nil, err
	}
	if out.Stdout == "" && out.Stderr == "" {
		out.Stdout = out.Output // An older peer answers with the combined output only.
	}
	var warning string
	if out.Truncated {
		warning = fmt.Sprintf("shell output is incomplete (capture limit: %d bytes); read large files in chunks", network.ShellOutputLimit)
		if input.RequireCompleteOutput {
			return nil, errors.New(warning)
		}
	}
	// Color codes only cost the agent tokens.
	return json.Marshal(codeShellOut{ExitCode: out.ExitCode, Stdout: ansiEscape.ReplaceAllString(out.Stdout, ""), Stderr: ansiEscape.ReplaceAllString(out.Stderr, ""), Truncated: out.Truncated, Warning: warning})
}

var ansiEscape = regexp.MustCompile(`\x1b\[[0-9;?]*[ -/]*[@-~]`)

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

func schemaToTS(name, description string, input, output *jsonschema.Schema) (string, bool) {
	if len(name)+len(codeTypeCut)+64 > codeTSTypeBudget {
		return "", true
	}
	args, argsCut := renderTSType(input, 0)
	result, resultCut := renderTSType(output, 0)
	declaration := fmt.Sprintf("declare function %s(input: %s): Promise<%s>;\n", name, args, result)
	if len(declaration)+len(codeTypeCut) > codeTSTypeBudget {
		return fmt.Sprintf("declare function %s(input: unknown): Promise<unknown>;\n", name), true
	}
	if summary := toolSummary(description); summary != "" {
		comment := "/** " + strings.ReplaceAll(summary, "*/", "") + ". */\n"
		if len(comment)+len(declaration)+len(codeTypeCut) > codeTSTypeBudget {
			return declaration, true
		}
		declaration = comment + declaration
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
	if len(schema.Types) == 0 {
		return renderTSKind(schema.Type, schema, depth)
	}
	var choices strings.Builder
	truncated := false
	for i, kind := range schema.Types {
		ts, cut := renderTSKind(kind, schema, depth)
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

func renderTSKind(kind string, schema *jsonschema.Schema, depth int) (string, bool) {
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
