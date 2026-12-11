package mcp

import (
	"bytes"
	"context"
	"encoding/base64"
	"encoding/json"
	"errors"
	"fmt"
	"maps"
	"slices"
	"strings"

	"github.com/google/jsonschema-go/jsonschema"
	"github.com/modelcontextprotocol/go-sdk/mcp"
)

// toolCatalogEntry is one callable MCP tool for direct dispatch (code-mode nested calls).
type toolCatalogEntry struct {
	name, description string
	input, output     *jsonschema.Schema
	call              func(ctx context.Context, input json.RawMessage) (json.RawMessage, error)
}

// catalog is filled while each MCP server is built; entries share call funcs per server build.
type catalog struct {
	entries []toolCatalogEntry
	byName  map[string]int
}

func newCatalog() *catalog {
	return &catalog{byName: make(map[string]int)}
}

func (c *catalog) add(entry toolCatalogEntry) {
	if _, dup := c.byName[entry.name]; dup {
		panic("duplicate tool catalog entry: " + entry.name)
	}
	c.byName[entry.name] = len(c.entries)
	c.entries = append(c.entries, entry)
}

// alwaysLoaded tools skip Claude Code's tool search: without it, a chat whose shell code mode
// replaced spent a turn finding execute before its first command.
var alwaysLoaded = map[string]bool{"execute": true}

// addTool adds a tool to cat for scripts and, unless server is nil, as a direct MCP tool.
func addTool[In, Out any](m *Server, server *mcp.Server, cat *catalog, name, description string, hints mcp.ToolAnnotations, handler mcp.ToolHandlerFor[In, Out], exact ...*jsonschema.Schema) {
	inputSchema := schemaFor[In]()
	if len(exact) != 0 {
		inputSchema = exact[0]
	}
	tool := &mcp.Tool{Name: name, Description: description, Annotations: &hints, InputSchema: inputSchema}
	if output := schemaFor[Out](); output.Type != "" {
		tool.OutputSchema = output // An untyped (any) result is text content only.
	}
	if alwaysLoaded[name] {
		tool.Meta = mcp.Meta{"anthropic/alwaysLoad": true}
	}
	if server != nil {
		mcp.AddTool(server, tool, handler)
	}
	cat.add(toolCatalogEntry{
		name: name, description: description, input: inputSchema, output: schemaFor[Out](),
		call: func(ctx context.Context, input json.RawMessage) (json.RawMessage, error) {
			var in In
			// Direct calls reject unknown fields by schema; a script's misnamed field would otherwise vanish.
			decoder := json.NewDecoder(bytes.NewReader(input))
			decoder.DisallowUnknownFields()
			if err := decoder.Decode(&in); err != nil {
				if strings.HasPrefix(err.Error(), "json: unknown field") {
					return nil, fmt.Errorf("%s: %s; it takes {%s}", name, strings.TrimPrefix(err.Error(), "json: "), strings.Join(slices.Sorted(maps.Keys(inputSchema.Properties)), ", "))
				}
				return nil, err
			}
			result, out, err := handler(ctx, nil, in)
			if err != nil {
				return nil, err
			}
			if result != nil && result.IsError {
				msg := "tool failed"
				if len(result.Content) > 0 {
					if text, ok := result.Content[0].(*mcp.TextContent); ok && text.Text != "" {
						msg = text.Text
					}
				}
				return nil, fmt.Errorf("%s", msg)
			}
			data, err := json.Marshal(out)
			if err != nil {
				return nil, err
			}
			return data, nil
		},
	})
}

// addMediaTool keeps the MCP content blocks intact and provides a JSON value to code mode.
func addMediaTool(server *mcp.Server, cat *catalog, tool *mcp.Tool, schema *jsonschema.Schema, call func(context.Context, json.RawMessage) *mcp.CallToolResult) {
	if server != nil {
		server.AddTool(tool, func(ctx context.Context, req *mcp.CallToolRequest) (*mcp.CallToolResult, error) {
			return call(ctx, req.Params.Arguments), nil
		})
	}
	cat.add(toolCatalogEntry{name: tool.Name, description: tool.Description, input: schema,
		call: func(ctx context.Context, raw json.RawMessage) (json.RawMessage, error) {
			result := call(ctx, raw)
			output := result.Content[0].(*mcp.TextContent).Text
			if result.IsError {
				return nil, errors.New(output)
			}
			if len(result.Content) == 1 {
				return json.RawMessage(output), nil
			}
			img := result.Content[1].(*mcp.ImageContent)
			if len(img.Data)+64 > codeImageBudget {
				return nil, errors.New("image exceeds the code mode image budget; capture a smaller region")
			}
			return json.Marshal(struct {
				Metadata json.RawMessage `json:"metadata"`
				ImageURL string          `json:"image_url"`
			}{json.RawMessage(output), "data:" + img.MIMEType + ";base64," + base64.StdEncoding.EncodeToString(img.Data)})
		},
	})
}
