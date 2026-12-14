//go:build darwin || linux

package mcp

import (
	"bufio"
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"image/png"
	"io"
	"net"
	"net/url"
	"os"
	"path/filepath"
	"regexp"
	"strings"
	"syscall"
	"time"

	"github.com/google/jsonschema-go/jsonschema"
	"github.com/modelcontextprotocol/go-sdk/mcp"
	"github.com/olegpustovit/agentpack/internal/crew"
	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/session"
)

const (
	computerLineLimit = 1 << 20
	computerTextLimit = 64 << 10
	computerCallLimit = 120 * time.Second
)

var (
	computerBindingName = regexp.MustCompile("^[A-Za-z0-9_-]{1,70}$")
	computerErrorCode   = regexp.MustCompile("^[a-z][a-z0-9_]{0,63}$")
)

type computerWindow struct {
	Window *uint64 `json:"window,omitempty"`
}

type computerQuery struct {
	computerWindow
	Selector string `json:"selector"`
}

type computerTarget struct {
	computerWindow
	Node     *uint64 `json:"node,omitempty"`
	Selector string  `json:"selector,omitempty"`
}

type computerValue struct {
	computerTarget
	Value string `json:"value"`
}

type computerLaunch struct {
	App string `json:"app"`
	URL string `json:"url,omitempty" jsonschema:"Optional HTTP(S) URL or built-in fixture address for Web."`
}

type computerInput struct {
	Text string `json:"text"`
}

type computerCapture struct {
	Region *[4]float32 `json:"region,omitempty" jsonschema:"Region as x, y, width, height in logical pixels."`
	Format string      `json:"format,omitempty"`
}

type crewComputer struct {
	dir   string
	slots chan struct{}
}

func addCrewComputerTools(m *Server, server *mcp.Server, cat *catalog, dir string) {
	if !filepath.IsAbs(dir) {
		return
	}
	computer := crewComputer{dir: filepath.Clean(dir), slots: make(chan struct{}, 8)}
	addComputerTool[struct{}](m, server, cat, computer, "window_list", "window.list", "windows", "List windows on this Crew agent's desktop.", readOnly)
	addComputerTool[computerWindow](m, server, cat, computer, "window_focus", "window.focus", "ok", "Set the agent's window focus without moving human focus.", mutating)
	addComputerTool[computerLaunch](m, server, cat, computer, "app_launch", "app.launch", "window", "Open the built-in Files, Notes, or Web app.", mutating)
	addComputerTool[computerWindow](m, server, cat, computer, "a11y_tree", "a11y.tree", "nodes", "Read public accessibility nodes, optionally in one window.", readOnly)
	addComputerTool[computerQuery](m, server, cat, computer, "a11y_query", "a11y.query", "matches", "Find public accessibility nodes by selector, optionally in one window.", readOnly)
	addComputerTool[computerTarget](m, server, cat, computer, "a11y_focus", "a11y.focus", "ok", "Set the agent's semantic focus without moving human focus.", mutating)
	addComputerTool[computerTarget](m, server, cat, computer, "a11y_press", "a11y.press", "press", "Invoke a public node's semantic action. The desktop may wait for human approval.", mutating)
	addComputerTool[computerValue](m, server, cat, computer, "a11y_set_value", "a11y.set_value", "ok", "Replace the text in a public editable node.", mutating)
	addComputerTool[computerInput](m, server, cat, computer, "input_type", "input.type", "ok", "Append text to the agent's focused editable node.", mutating)
	addComputerTool[computerCapture](m, server, cat, computer, "screenshot", "screenshot", "data", "Capture a PNG of the agent's desktop or a region (in execute, pass the returned image_url to image({image_url})).", readOnly)
}

func addComputerTool[In any](m *Server, server *mcp.Server, cat *catalog, computer crewComputer, name, action, resultKey, description string, hints mcp.ToolAnnotations) {
	schema := schemaFor[In]()
	for _, key := range []string{"window", "node"} {
		if prop := schema.Properties[key]; prop != nil {
			prop.Minimum = jsonschema.Ptr(1.0)
			prop.Maximum = jsonschema.Ptr(float64(1<<53 - 1))
		}
	}
	for _, key := range []string{"text", "value", "selector", "url"} {
		if prop := schema.Properties[key]; prop != nil {
			prop.MaxLength = jsonschema.Ptr(computerTextLimit)
		}
	}
	if selector := schema.Properties["selector"]; selector != nil {
		selector.MinLength = jsonschema.Ptr(1)
	}
	if schema.Properties["node"] != nil {
		schema.OneOf = []*jsonschema.Schema{{Required: []string{"node"}}, {Required: []string{"selector"}}}
	}
	if prop := schema.Properties["app"]; prop != nil {
		prop.Enum = []any{"files", "notes", "web"}
		schema.If = &jsonschema.Schema{Required: []string{"url"}}
		schema.Then = &jsonschema.Schema{Properties: map[string]*jsonschema.Schema{"app": {Enum: []any{"web"}}}}
	}
	if prop := schema.Properties["format"]; prop != nil {
		prop.Enum = []any{"png"}
	}
	resolved, err := schema.Resolve(nil)
	if err != nil {
		panic(err)
	}
	addMediaTool(server, cat, &mcp.Tool{Name: name, Description: description, Annotations: &hints, InputSchema: schema}, schema,
		func(ctx context.Context, raw json.RawMessage) (result *mcp.CallToolResult) {
			if raw == nil {
				raw = json.RawMessage(`{}`)
			}
			ctx, event := obs.Start(ctx, "mcp", "crew_computer")
			defer event.End()
			event.Set("tool", name)
			defer func() {
				if result.IsError {
					event.Fail(errors.New("crew computer call failed"))
				}
			}()
			actor, _ := session.ActorFrom(ctx)
			provider, ok := m.host.(interface{ CrewTurns() CrewTurns })
			if !ok || actor.Chat == "" {
				return computerFailure("invalid_binding", "not_sent")
			}
			info, err := session.StoredSession(ctx, m.store.Reader, actor.Chat)
			if err != nil || info.CrewLink == nil || !info.CrewLink.TurnChat || !info.CanRead(actor) {
				return computerFailure("invalid_binding", "not_sent")
			}
			host := provider.CrewTurns()
			if host == nil {
				return computerFailure("invalid_binding", "not_sent")
			}
			ctx, binding, done, err := host.BindSessionTurn(ctx, actor, *info.CrewLink)
			if err != nil {
				return computerFailure("invalid_binding", "not_sent")
			}
			defer done()
			if incoming, _ := ctx.Value(chatRequestContextKey{}).(context.Context); incoming != nil {
				requestCtx, cancel := context.WithCancel(ctx)
				defer cancel()
				stop := context.AfterFunc(incoming, cancel)
				defer stop()
				ctx = requestCtx
			}
			live := func(ctx context.Context) bool {
				return ctx.Err() == nil && host.ValidateCrewTurn(ctx, binding) && ctx.Err() == nil
			}
			var args map[string]any
			if json.Unmarshal(raw, &args) != nil || args == nil || resolved.Validate(args) != nil {
				return computerFailure("invalid_arguments", "not_sent")
			}
			if address, ok := args["url"].(string); ok && address != "" {
				address, valid := computerWebAddress(address)
				if !valid {
					return computerFailure("invalid_arguments", "not_sent")
				}
				if address == "" {
					delete(args, "url")
				} else {
					args["url"] = address
				}
			}
			if action == "screenshot" {
				if region, ok := args["region"].([]any); ok && (region[2].(float64) <= 0 || region[3].(float64) <= 0) {
					return computerFailure("invalid_arguments", "not_sent")
				}
				args["format"] = "png"
			}
			for _, key := range []string{"text", "value", "selector", "url"} {
				if value, ok := args[key].(string); ok && len(value) > computerTextLimit {
					return computerFailure("invalid_arguments", "not_sent")
				}
			}
			args["id"], args["action"] = 1, action
			line, err := json.Marshal(args)
			if err != nil || len(line) > computerLineLimit {
				return computerFailure("invalid_arguments", "not_sent")
			}
			return computer.call(ctx, binding, live, append(line, '\n'), resultKey)
		})
}

func computerWebAddress(address string) (string, bool) {
	// Older desktops open the built-in start page when the URL is omitted and take bare fixture addresses.
	switch address {
	case "agentpack://start", "agentpack://start/":
		return "", true
	case "forms.test/signup", "shop.test/checkout", "docs.test/protocol",
		"agentpack://forms.test/signup", "agentpack://shop.test/checkout", "agentpack://docs.test/protocol":
		return strings.TrimPrefix(address, "agentpack://"), true
	}
	target, err := url.Parse(address)
	return address, err == nil && (target.Scheme == "http" || target.Scheme == "https") && target.Hostname() != "" && target.User == nil
}

func (c crewComputer) call(ctx context.Context, binding crew.Binding, live func(context.Context) bool, line []byte, resultKey string) *mcp.CallToolResult {
	agent := binding.AgentID
	if !computerBindingName.MatchString(agent) || !computerBindingName.MatchString(binding.ThreadID) {
		return computerFailure("invalid_binding", "not_sent")
	}
	select {
	case c.slots <- struct{}{}:
		defer func() { <-c.slots }()
	default:
		return computerFailure("busy", "not_sent")
	}
	path := filepath.Join(c.dir, agent+".sock")
	if !privateComputerFile(c.dir, os.ModeDir|0700) || !privateComputerFile(path, os.ModeSocket|0600) {
		return computerFailure("disconnected", "not_sent")
	}
	ctx, cancel := context.WithTimeout(ctx, computerCallLimit)
	defer cancel()
	conn, err := (&net.Dialer{Timeout: 2 * time.Second}).DialContext(ctx, "unix", path)
	if err != nil {
		return computerFailure("disconnected", "not_sent")
	}
	defer conn.Close()
	stop := context.AfterFunc(ctx, func() { _ = conn.Close() })
	defer stop()
	deadline, _ := ctx.Deadline()
	if conn.SetDeadline(deadline) != nil || !sameComputerPeer(conn.(*net.UnixConn)) {
		return computerFailure("disconnected", "not_sent")
	}
	if !live(ctx) {
		return computerFailure("revoked", "not_sent")
	}
	if n, err := conn.Write(line); err != nil || n != len(line) {
		return computerSocketFailure(ctx, err)
	}

	// Allow unsolicited events while the host waits for a decision, within the same time and byte budgets.
	reader := bufio.NewReaderSize(io.LimitReader(conn, 2*(computerLineLimit+1)), computerLineLimit+1)
	for {
		line, err := reader.ReadSlice('\n')
		if err == bufio.ErrBufferFull || (err == io.EOF && len(line) != 0) {
			return computerFailure("invalid_response", "unknown")
		}
		if err != nil {
			return computerSocketFailure(ctx, err)
		}
		var reply map[string]json.RawMessage
		if json.Unmarshal(line, &reply) != nil || reply == nil {
			return computerFailure("invalid_response", "unknown")
		}
		if reply["id"] == nil {
			var event string
			if json.Unmarshal(reply["type"], &event) == nil && event != "" {
				continue
			}
		}
		if string(reply["id"]) != "1" || reply["type"] != nil {
			return computerFailure("invalid_response", "unknown")
		}
		if string(reply["pending"]) == "true" && reply["error"] == nil {
			continue
		}
		if !live(ctx) {
			return computerSocketFailure(ctx, nil)
		}
		delete(reply, "id")
		return computerReply(reply, resultKey)
	}
}

func privateComputerFile(path string, mode os.FileMode) bool {
	info, err := os.Lstat(path)
	if err != nil || info.Mode() != mode {
		return false
	}
	stat := info.Sys().(*syscall.Stat_t)
	return stat.Uid == uint32(os.Geteuid()) && (mode.IsDir() || stat.Nlink == 1)
}

func sameComputerPeer(conn *net.UnixConn) bool {
	raw, err := conn.SyscallConn()
	if err != nil {
		return false
	}
	var same bool
	err = raw.Control(func(fd uintptr) {
		uid, err := computerPeerUID(int(fd))
		same = err == nil && uid == uint32(os.Geteuid())
	})
	return err == nil && same
}

func computerSocketFailure(ctx context.Context, err error) *mcp.CallToolResult {
	if ctx.Err() == context.DeadlineExceeded || os.IsTimeout(err) {
		return computerFailure("timeout", "unknown")
	}
	return computerFailure("disconnected", "unknown")
}

func computerFailure(code, outcome string) *mcp.CallToolResult {
	return toolError(fmt.Errorf("{\"error\":%q,\"outcome\":%q}", code, outcome))
}

func computerReply(reply map[string]json.RawMessage, resultKey string) *mcp.CallToolResult {
	if raw, present := reply["error"]; present {
		var code string
		if json.Unmarshal(raw, &code) != nil || !computerErrorCode.MatchString(code) {
			return computerFailure("invalid_response", "unknown")
		}
		return toolError(fmt.Errorf("{\"error\":%q}", code))
	}
	if resultKey == "press" {
		resultKey = "ok"
		// Pressing an item in Files can open a new window.
		if reply["window"] != nil {
			resultKey = "window"
		}
	}
	value := reply[resultKey]
	if len(value) == 0 || string(value) == "null" {
		return computerFailure("invalid_response", "unknown")
	}
	switch resultKey {
	case "windows", "nodes", "matches":
		if value[0] != '[' {
			return computerFailure("invalid_response", "unknown")
		}
	case "window":
		var window uint64
		if json.Unmarshal(value, &window) != nil || window == 0 || window > 1<<53-1 {
			return computerFailure("invalid_response", "unknown")
		}
	case "ok":
		if string(value) != "true" {
			return computerFailure("invalid_response", "unknown")
		}
	}
	var imageContent *mcp.ImageContent
	if resultKey == "data" {
		var data []byte
		var width, height int
		if string(reply["format"]) != "\"png\"" || json.Unmarshal(value, &data) != nil || len(data) > 720<<10 ||
			json.Unmarshal(reply["width"], &width) != nil || json.Unmarshal(reply["height"], &height) != nil {
			return computerFailure("invalid_response", "unknown")
		}
		image, err := png.DecodeConfig(bytes.NewReader(data))
		if err != nil || image.Width != width || image.Height != height || width > 4096 || height > 4096 {
			return computerFailure("invalid_response", "unknown")
		}
		delete(reply, "data")
		imageContent = &mcp.ImageContent{MIMEType: "image/png", Data: data}
	}
	text, err := json.Marshal(reply)
	if err != nil {
		return computerFailure("invalid_response", "unknown")
	}
	result := &mcp.CallToolResult{Content: []mcp.Content{&mcp.TextContent{Text: string(text)}}}
	if imageContent != nil {
		result.Content = append(result.Content, imageContent)
	}
	return result
}
