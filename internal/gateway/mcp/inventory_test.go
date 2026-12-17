package mcp

import (
	"os"
	"slices"
	"strings"
	"testing"

	"github.com/modelcontextprotocol/go-sdk/mcp"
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
}
