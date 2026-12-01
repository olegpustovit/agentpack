package mcp

import (
	"context"
	"encoding/json"
	"fmt"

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

func addTool[In, Out any](m *Server, server *mcp.Server, cat *catalog, name, description string, hints mcp.ToolAnnotations, handler mcp.ToolHandlerFor[In, Out]) {
	mcp.AddTool(server, &mcp.Tool{Name: name, Description: description, Annotations: &hints, InputSchema: schemaFor[In](), OutputSchema: schemaFor[Out]()}, handler)
	cat.add(toolCatalogEntry{
		name: name, description: description, input: schemaFor[In](), output: schemaFor[Out](),
		call: func(ctx context.Context, input json.RawMessage) (json.RawMessage, error) {
			var in In
			if err := json.Unmarshal(input, &in); err != nil {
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
