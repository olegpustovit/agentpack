package staging

import (
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"testing"

	"github.com/olegpustovit/agentpack/internal/cache"
	base "github.com/olegpustovit/agentpack/internal/harness"

	"github.com/olegpustovit/agentpack/internal/lockfile"
	"github.com/olegpustovit/agentpack/internal/manifest"
	"github.com/olegpustovit/agentpack/internal/mcp"
)

func TestCollectMCPPrecedenceAndJSONC(t *testing.T) {
	project := t.TempDir()
	if err := os.Mkdir(filepath.Join(project, ".agents"), 0o755); err != nil {
		t.Fatal(err)
	}
	dot := `{"mcpServers":{"shared":{"command":"dot"},"url":{"url":"https://example.test/mcp"}}} // comment`
	if err := os.WriteFile(filepath.Join(project, ".agents", "mcp.json"), []byte(dot), 0o644); err != nil {
		t.Fatal(err)
	}
	manifestCommand := "manifest"
	projectManifest := &manifest.Manifest{MCP: manifest.MCPSection{Servers: map[string]mcp.Server{"shared": {Command: &manifestCommand}}}}
	entries, err := CollectMCP(project, lockfile.PackLock{}, projectManifest, nil)
	if err != nil {
		t.Fatal(err)
	}
	if got := *entries["shared"].Server.Command; got != "dot" {
		t.Fatalf("precedence command = %q", got)
	}
	if entries["shared"].Source != mcp.DotAgents || entries["url"].Source != mcp.DotAgents {
		t.Fatalf("wrong provenance: %#v", entries)
	}
}

func TestCollectMCPSkipsMalformedDotAgentsFile(t *testing.T) {
	project := t.TempDir()
	if err := os.Mkdir(filepath.Join(project, ".agents"), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(project, ".agents", "mcp.json"), []byte("{"), 0o644); err != nil {
		t.Fatal(err)
	}
	plan, err := CollectMCPPlan(project, lockfile.PackLock{}, nil, nil)
	if err != nil {
		t.Fatal(err)
	}
	if len(plan.Entries) != 0 {
		t.Fatalf("entries = %#v", plan.Entries)
	}
	if len(plan.Warnings) != 1 || plan.Warnings[0].Source != ".agents/mcp.json" || plan.Warnings[0].Message != "invalid MCP definition" {
		t.Fatalf("omissions = %#v", plan.Warnings)
	}
}

func TestCollectMCPReadsEveryPublishedPluginLocation(t *testing.T) {
	t.Setenv("AGENTPACK_HOME", t.TempDir())
	write := func(key, relative, body string) {
		t.Helper()
		root, err := cache.EntryDir(key)
		if err != nil {
			t.Fatal(err)
		}
		path := filepath.Join(root, filepath.FromSlash(relative))
		if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(path, []byte(body), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	// The bare map of the official playwright, firebase, gitlab and laravel-boost plugins.
	write("a-bare", ".claude-plugin/plugin.json", `{"name":"playwright"}`)
	write("a-bare", ".mcp.json", `{"playwright":{"command":"npx","args":["@playwright/mcp@latest"]},"gitlab":{"type":"http","url":"https://gitlab.com/api/v4/mcp"}}`)
	// Inline in plugin.json, and a file the Codex manifest names; Claude Code's definition wins.
	write("b-inline", ".claude-plugin/plugin.json", `{"name":"context-mode","mcpServers":{"context-mode":{"command":"node","args":["${CLAUDE_PLUGIN_ROOT}/start.mjs"]}}}`)
	write("b-inline", ".cursor-plugin/plugin.json", `{"name":"context-mode","mcpServers":{"context-mode":{"command":"npx","args":["-y","context-mode"]},"cursor-only":{"url":"https://example.test/mcp"}}}`)
	write("b-inline", ".codex-plugin/plugin.json", `{"name":"context-mode","mcpServers":"./.codex-plugin/mcp.json"}`)
	write("b-inline", ".codex-plugin/mcp.json", `{"mcpServers":{"context-mode":{"command":"node","args":["./start.mjs"]},"codex-only":{"command":"codex-server"}}}`)
	// A declaration that leaves the package is skipped; the rest of the package still loads.
	write("c-escape", ".claude-plugin/plugin.json", `{"name":"escape","mcpServers":["../b-inline/.codex-plugin/mcp.json","./servers.json","https://example.test/bundle.mcpb"]}`)
	write("c-escape", "servers.json", `{"kept":{"command":"kept"},"broken":{"args":["no command"]}}`)
	lock := lockfile.PackLock{Packages: []lockfile.Package{
		{Module: "github.com/o/bare", Kind: lockfile.PackagePlugin, CacheKey: "a-bare"},
		{Module: "github.com/o/inline", Kind: lockfile.PackagePlugin, CacheKey: "b-inline"},
		{Module: "github.com/o/escape", Kind: lockfile.PackagePlugin, CacheKey: "c-escape"},
	}}
	entries, err := CollectMCP(t.TempDir(), lock, nil, nil)
	if err != nil {
		t.Fatal(err)
	}
	names := entries.Names()
	if want := "[codex-only context-mode cursor-only gitlab kept playwright]"; fmt.Sprint(names) != want {
		t.Fatalf("servers = %v, want %s", names, want)
	}
	if !entries["gitlab"].Server.IsRemote() || *entries["playwright"].Server.Command != "npx" {
		t.Fatalf("bare map entries = %#v", entries)
	}
	winner := entries["context-mode"]
	if *winner.Server.Command != "node" || winner.Server.Args[0] != "${CLAUDE_PLUGIN_ROOT}/start.mjs" || winner.Module != "github.com/o/inline" || winner.CacheKey != "b-inline" || winner.Source != mcp.Plugin {
		t.Fatalf("context-mode = %#v", winner)
	}
}

func TestProjectedCodeServersCoverEveryStagedServer(t *testing.T) {
	endpoint, other, cmd := "https://inbox.example/mcp", "https://open.example/mcp", "docker"
	entries := mcp.Entries{
		"inbox":    {Server: mcp.Server{URL: &endpoint}},
		"shadowed": {Server: mcp.Server{URL: &endpoint}},
		"local":    {Server: mcp.Server{Command: &cmd, Args: []string{"run"}, Credential: "env"}},
		"plain":    {Server: mcp.Server{Command: &cmd, Args: []string{"plain"}}},
		"open":     {Server: mcp.Server{URL: &other}},
	}
	index := mcp.CredentialIndex{Credentials: []mcp.CredentialRef{
		{ID: "default", Match: endpoint, Kind: mcp.CredentialOAuth},
		{ID: "chosen", Match: endpoint, Kind: mcp.CredentialHeader},
		{ID: "env", Kind: mcp.CredentialEnv},
	}}
	bridged, _ := mcp.ApplyCredentials(entries, index, mcp.ProjectLogins{URLs: map[string]string{endpoint: "chosen"}}, "/bin/agentpack")
	projection := base.MCPProjection{Servers: []base.MCPProjectedServer{
		{Name: "inbox"}, {Name: "shadowed", Winner: "user"}, {Name: "local"}, {Name: "plain"}, {Name: "open"},
	}}
	got := projectedCodeServers(bridged, projection)
	if len(got) != 4 || got["inbox"].Credential != "chosen" || got["inbox"].URL != endpoint ||
		got["local"].Credential != "env" || got["local"].Command != "docker" || got["local"].Args[0] != "run" ||
		got["plain"].Command != "docker" || got["plain"].Credential != "" || got["open"].URL != other {
		t.Fatalf("code servers %+v", got)
	}
	bundle := filepath.Join(t.TempDir(), "bundle")
	if err := writeCodeServers(bundle, map[base.Target]map[string]mcp.CodeServer{base.Claude: got}); err != nil {
		t.Fatal(err)
	}
	path := filepath.Join(bundle, mcp.CodeServersFile)
	var recorded map[base.Target]map[string]mcp.CodeServer
	data, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	if err := json.Unmarshal(data, &recorded); err != nil || recorded[base.Claude]["inbox"].Credential != "chosen" {
		t.Fatalf("staged bindings %s, error %v", data, err)
	}
	if err := writeCodeServers(bundle, nil); err != nil {
		t.Fatal(err)
	}
	if _, err := os.Stat(path); !os.IsNotExist(err) {
		t.Fatalf("removed bindings are still staged: %v", err)
	}
}
