package sync

import (
	"maps"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/olegpustovit/agentpack/internal/cache"
	"github.com/olegpustovit/agentpack/internal/environment"
	base "github.com/olegpustovit/agentpack/internal/harness"
	"github.com/olegpustovit/agentpack/internal/lockfile"
	"github.com/olegpustovit/agentpack/internal/mcp"
)

// contentFixture builds a definition with a plugin package, modes, a pinned
// manifest MCP server, a contract and .agents content under root, with its own
// home, agentpack home and staging root.
func contentFixture(t *testing.T, root string) (definition string) {
	t.Helper()
	home := filepath.Join(root, "home")
	t.Setenv("HOME", home)
	t.Setenv("USERPROFILE", home)
	t.Setenv("XDG_CONFIG_HOME", filepath.Join(home, ".config"))
	t.Setenv("XDG_DATA_HOME", filepath.Join(home, ".local", "share"))
	t.Setenv("AGENTPACK_HOME", filepath.Join(root, "agentpack"))
	setTestStagingRoot(t, filepath.Join(root, "staging"))
	for _, key := range []string{"OPENCODE_CONFIG", "OPENCODE_CONFIG_DIR", "OPENCODE_CONFIG_CONTENT", "PI_CONFIG_DIR", "PI_CODING_AGENT_DIR", "OMP_PROFILE", "PI_PROFILE", "PI_CONFIG_FILES"} {
		t.Setenv(key, "")
	}
	for _, env := range []string{"CLAUDE_CODE_PATH", "OPENCODE_PATH", "CODEX_PATH", "CURSOR_AGENT_PATH", "GROK_PATH", "AGY_PATH", "OMP_PATH"} {
		t.Setenv(env, filepath.Join(root, "missing-binary"))
	}
	definition = filepath.Join(root, "definition")
	source := filepath.Join(root, "source")
	write := func(path, body string) {
		t.Helper()
		if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(path, []byte(body), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	write(filepath.Join(source, ".claude-plugin/plugin.json"), `{"name":"demo"}`)
	write(filepath.Join(source, "skills/a/SKILL.md"), "---\nname: a\ndescription: A\n---\nA\n")
	write(filepath.Join(source, "skills/b/SKILL.md"), "---\nname: b\ndescription: B\n---\nB\n")
	write(filepath.Join(source, "commands/c.md"), "---\ndescription: C\n---\nRun C\n")
	write(filepath.Join(source, "hooks/hooks.json"), `{"hooks":{"SessionStart":[{"hooks":[{"type":"command","command":"echo start"}]}]}}`)
	write(filepath.Join(source, "mcp.json"), `{"mcpServers":{"one":{"url":"https://one.example/mcp"}}}`)
	write(filepath.Join(definition, "agentpack.toml"), `name = "golden"
version = "0.1.0"

[dependencies]
demo = { path = "../source" }

[modes.default]
base = "all"

[modes.a]
base = "none"
enable = ["package-path:demo:skills/a/SKILL.md", "mcp:files", ".agents:skills/x/SKILL.md"]

[mcp.servers.files]
command = "npx"
args = ["-y", "@example/files", "--token=secret"]
env = { KEY = "value" }
`)
	write(filepath.Join(definition, "contract.json"), `{"schema_version":1,"unknown_required":"warn"}`)
	write(filepath.Join(definition, ".agents/skills/x/SKILL.md"), "---\nname: x\ndescription: X\n---\nX\n")
	write(filepath.Join(definition, ".agents/skills/y/SKILL.md"), "---\nname: y\ndescription: Y\n---\nY\n")
	write(filepath.Join(definition, ".agents/mcp.json"), `{"mcpServers":{"dot":{"url":"https://dot.example/mcp"}}}`)
	// Restore the same frozen pin on each host. Resolving a local dependency
	// afresh uses native path separators when assigning its commit.
	const commit = "a8c91ee0c5b026f935d599712f5bf06c53bc09bf"
	pkg := lockfile.Package{
		Module: "demo", Direct: true, URL: cache.FileURL(source), Kind: lockfile.PackagePlugin,
		CacheKey: cache.ComputeKey("golden\x00" + commit), Commit: commit,
	}
	digest, _, err := cache.RefetchPackage(pkg, nil)
	if err != nil {
		t.Fatal(err)
	}
	pkg.ContentHash = digest
	command := "npx"
	server := mcp.Server{Command: &command, Args: []string{"-y", "@example/files", "--token=secret"}}
	lock := lockfile.PackLock{
		Meta:     lockfile.Meta{Name: "golden", Version: "0.1.0"},
		Packages: []lockfile.Package{pkg},
		MCPServers: []mcp.LockedServer{{
			Name: "files", Source: "manifest", Launcher: "npm", Status: "pinned", Definition: server.Definition(),
			Requested: "@example/files", Package: "@example/files", Version: "1.2.3", Integrity: "sha512-AAAA", Registry: "https://registry.npmjs.org",
		}},
	}
	if err := lock.Save(definition); err != nil {
		t.Fatal(err)
	}
	return definition
}

func contentIdentities(t *testing.T, definition string) (content, generations map[string]string) {
	t.Helper()
	content, generations = map[string]string{}, map[string]string{}
	for _, item := range []struct {
		mode   string
		target base.Target
	}{{"", base.Claude}, {"", base.Codex}, {"a", base.Codex}} {
		value, err := EnvironmentDigest(definition, definition, item.mode, item.target)
		if err != nil {
			t.Fatal(err)
		}
		content["environment "+item.mode+"/"+string(item.target)] = value
		target := item.target
		report, err := NewService().Preflight(t.Context(), definition, PreflightOptions{Target: &target, WorkspaceRoot: definition, Mode: item.mode, Policy: environment.PolicyCI})
		if err != nil {
			t.Fatal(err)
		}
		content["source"] = report.SourceIdentity
		generations[item.mode+"/"+string(item.target)] = report.GenerationID
	}
	return content, generations
}

// TestContentIdentitiesGolden pins portable content digests and verifies that
// generation IDs survive relocation and distinguish modes and targets.
func TestContentIdentitiesGolden(t *testing.T) {
	var firstGenerations map[string]string
	for _, root := range []string{filepath.Join(t.TempDir(), "first"), filepath.Join(t.TempDir(), "elsewhere", "second")} {
		content, generations := contentIdentities(t, contentFixture(t, root))
		for name, golden := range contentGolden {
			if value := content[name]; value != golden {
				t.Errorf("%s at %s = %q, want %q", name, root, value, golden)
			}
		}
		// Generation includes the native filesystem metadata of .agents.
		if firstGenerations == nil {
			firstGenerations = generations
			seen := map[string]bool{}
			for selection, generation := range generations {
				if !strings.HasPrefix(generation, "sha256:") || seen[generation] {
					t.Errorf("generation for %s is invalid or reused: %q", selection, generation)
				}
				seen[generation] = true
			}
		} else if !maps.Equal(generations, firstGenerations) {
			t.Errorf("relocation changed generations: got %v, want %v", generations, firstGenerations)
		}
	}
}

var contentGolden = map[string]string{
	"environment /claude": "b63501f024e03e38fd241f01b5ecb03a874f6c882d0622fcbbec2bb550c6c861",
	"environment /codex":  "b63501f024e03e38fd241f01b5ecb03a874f6c882d0622fcbbec2bb550c6c861",
	"environment a/codex": "389c3ece23f78a223fc9fabd8c12a686f6c2b0b7260f0699838981f72423309b",
	"source":              "sha256-source-v1:aa2696f77e86e93106740acf2279456004ee9a145489c2582421293daa62192c",
}
