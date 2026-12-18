package mcp

import (
	"bytes"
	"encoding/json"
	"os"
	"slices"
	"strings"
	"testing"

	"github.com/modelcontextprotocol/go-sdk/mcp"

	"github.com/olegpustovit/agentpack/internal/session"
)

// The tool list behind docs/research/rust-host-parity.md, per server flavour. Regenerate with
// scripts/host-parity.py --write.
func TestToolInventory(t *testing.T) {
	m := testServer(t)
	var lines []string
	add := func(flavour string, cat *catalog) {
		for _, entry := range cat.entries {
			lines = append(lines, flavour+" "+entry.name)
		}
	}
	add("std", m.stdCat)
	add("code", m.codeCat)
	crew := newCatalog()
	m.buildMCPServer(mcp.NewServer(&mcp.Implementation{Name: "agentpack", Version: "1"}, nil), crew, false, true)
	add("crew", crew)
	slices.Sort(lines)
	got := strings.Join(lines, "\n") + "\n"
	const golden = "testdata/tools.txt"
	if os.Getenv("AGENTPACK_UPDATE_HOST_INVENTORY") == "1" {
		if err := os.WriteFile(golden, []byte(got), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	want, err := os.ReadFile(golden)
	if err != nil {
		t.Fatal(err)
	}
	if got != strings.ReplaceAll(string(want), "\r\n", "\n") {
		t.Errorf("MCP tools changed; run scripts/host-parity.py --write and give new rows a Rust status:\ngot:\n%s", got)
	}
	checkToolLists(t, m)
}

// checkToolLists pins what the Rust host serves for initialize and tools/list, per server
// flavour, as the Go SDK sends it to an owner's client.
func checkToolLists(t *testing.T, m *Server) {
	t.Helper()
	if _, err := m.store.DB.Exec("INSERT INTO users(email,role,incarnation) VALUES('owner@example.com','owner','owner')"); err != nil {
		t.Fatal(err)
	}
	ctx := session.WithActor(t.Context(), session.Actor{Kind: "browser", User: "owner@example.com", Incarnation: "owner"})
	type catalogTool struct {
		Name        string `json:"name"`
		Description string `json:"description"`
		Declaration string `json:"declaration"`
	}
	type flavour struct {
		Instructions string               `json:"instructions"`
		List         *mcp.ListToolsResult `json:"list"`
		Catalog      []catalogTool        `json:"catalog,omitempty"`
	}
	lists := map[string]flavour{}
	for name, server := range map[string]*mcp.Server{"std": m.stdMCP, "code": m.codeMCP, "crew": m.crewMCP, "crew_code": m.crewCodeMCP} {
		ct, st := mcp.NewInMemoryTransports()
		if _, err := server.Connect(ctx, st, nil); err != nil {
			t.Fatal(err)
		}
		session, err := mcp.NewClient(&mcp.Implementation{Name: "inventory", Version: "1"}, nil).Connect(ctx, ct, nil)
		if err != nil {
			t.Fatal(err)
		}
		list, err := session.ListTools(ctx, nil)
		if err != nil {
			t.Fatal(err)
		}
		_ = session.Close()
		list.Meta, list.ResultType = nil, "" // the client's own annotations, not on the wire
		entry := flavour{Instructions: session.InitializeResult().Instructions, List: list}
		var cat *catalog
		switch name {
		case "code":
			cat = m.codeCat
		case "crew_code":
			cat = newCatalog()
			m.buildMCPServer(mcp.NewServer(&mcp.Implementation{Name: "agentpack", Version: "1"}, nil), cat, true, true)
		}
		if cat != nil {
			for _, tool := range codeTools(cat) {
				if codeExcluded[tool.name] {
					continue
				}
				ts, truncated := schemaToTS(tool.name, tool.description, tool.input, tool.output)
				if truncated {
					ts += codeTypeCut
				}
				entry.Catalog = append(entry.Catalog, catalogTool{tool.name, tool.description, ts})
			}
		}
		lists[name] = entry
	}
	got, err := json.MarshalIndent(lists, "", " ")
	if err != nil {
		t.Fatal(err)
	}
	got = append(got, '\n')
	const golden = "../../../rustlibs/host/src/gateway/mcp/tools.json"
	if os.Getenv("AGENTPACK_UPDATE_HOST_INVENTORY") == "1" {
		if err := os.WriteFile(golden, got, 0o644); err != nil {
			t.Fatal(err)
		}
	}
	want, err := os.ReadFile(golden)
	if err != nil {
		t.Fatal(err)
	}
	if !bytes.Equal(got, bytes.ReplaceAll(want, []byte("\r\n"), []byte("\n"))) {
		t.Error("MCP tool schemas changed; run scripts/host-parity.py --write")
	}
}
