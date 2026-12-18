package manifest

import (
	"fmt"
	"github.com/pelletier/go-toml/v2"
	"os"
	"path/filepath"
	"reflect"
	"strings"
	"testing"

	"github.com/olegpustovit/agentpack/internal/mcp"
	"github.com/olegpustovit/agentpack/internal/mode"
	"github.com/olegpustovit/agentpack/internal/paths"
)

func TestNativeProjectManifestParity(t *testing.T) {
	root := filepath.Join(t.TempDir(), "definition")
	if err := os.Mkdir(root, 0o700); err != nil {
		t.Fatal(err)
	}
	if err := WriteStub(root, "demo", "1.2.3"); err != nil {
		t.Fatal(err)
	}
	if err := AppendDependencyPin(root, "github.com/acme/demo/skills/foo.bar", "HEAD"); err != nil {
		t.Fatal(err)
	}
	if err := AppendDependencyPin(root, "github.com/acme/demo", "dev"); err != nil {
		t.Fatal(err)
	}
	if err := AppendDependencyPin(root, "library/library-id", "revision"); err != nil {
		t.Fatal(err)
	}
	if err := AppendPathDependency(root, "notes", "./project notes"); err != nil {
		t.Fatal(err)
	}
	if err := ReplaceModes(root, map[string]mode.Definition{
		mode.DefaultName: {Base: mode.BaseAll},
		"quiet.tools":    {Base: mode.BaseNone, Enable: []string{"mcp:test#tool"}, Disable: []string{"skill:other"}},
	}); err != nil {
		t.Fatal(err)
	}
	if err := AddMCPServer(root, "test#tool", mcp.Server{
		Type: new("http"), URL: new("https://example.test/"), Command: new("cmd"), Cwd: new("."),
		Args: []string{"one,two", "é\u0085"}, Disabled: new(false),
		Env: map[string]string{"NAME": "value\x00!"}, Headers: map[string]string{"X.Key": "value"},
		OAuth:      &mcp.OAuth{ClientID: "id", ClientSecret: "dummy", CallbackPort: 3141, MetadataURL: "https://example.test/metadata", Scopes: []string{"basic"}},
		Credential: "fixture",
	}); err != nil {
		t.Fatal(err)
	}
	if err := SetMCPEnabled(root, map[string]bool{"test#tool": false}); err != nil {
		t.Fatal(err)
	}
	canonical, err := os.ReadFile(paths.ManifestPath(root))
	if err != nil {
		t.Fatal(err)
	}
	for _, tc := range []struct {
		name    string
		data    []byte
		decoded bool
	}{
		{"project writer", canonical, true},
		{"directory defaults", []byte("# comment\r\n[dependencies]\r\n[modes]\r\n"), true},
		{"explicit dot and empty defaults", []byte("name = '.'\nversion = ''\ndescription = 'desc'\n"), true},
		{"declarative tables and empty collections", []byte("[dependencies.'path.note']\npath = 'pkg'\nextension = ''\n[modes.'demo.mode']\nenable = []\n[modes]\n[mcp.servers.foo]\nargs = []\n[mcp.servers.foo.oauth]\n[mcp.servers.foo.env]\n[mcp.enabled]\n"), true},
		{"quoted keys and inline syntax", []byte("'name' = 'other'\ndependencies = {'x.y' = {}, short = 'main'}\nmcp = {servers = {http = {url = 'https://example.test', oauth = {callback_port = -45}}}}\n"), true},
		{"inline empty maps", []byte("mcp = {enabled = {}, servers = {tool = {env = {}, headers = {}}}}\n"), true},
		{"empty manifest", []byte{}, true},
		{"multiline array", []byte("[modes.default]\nenable = [\n 'skill:demo',\n]\n"), true},
		{"dotted assignment", []byte("dependencies.'demo' = {path = 'pkg'}\n"), true},
		{"native app and env decoding", []byte("[env]\nAPP_SECRET = {secret = true}\n[apps.dev]\nrun = 'echo hello'\nport = 4020\n"), true},
		{"unknown key remains compatible", []byte("name = 'demo'\nauthor = 'person'\n"), true},
		{"case-folded fields and nested extensions", []byte("NAME = 'demo'\n[MODES.quiet]\nBASE = 'none'\nextension = [7]\n[MCP.Servers.test]\nURL = 'https://example.test/mcp'\nextension = { nested = true }\n[MCP.Servers.test.OAuth]\nCLIENT_ID = 'fixture'\nauthor = true\n"), true},
		{"invalid app", []byte("[apps.dev]\nrun = ''\n"), false},
		{"invalid mode", []byte("[modes.demo]\nbase = 'bad'\n"), false},
		{"non-string dependency field", []byte("[dependencies]\ndemo = {path = 42}\n"), false},
		{"unknown library dependency field", []byte("[dependencies]\n'library/example' = {branch = 'dev', other = 'unsupported'}\n"), false},
		{"duplicate table", []byte("[modes.demo]\nbase = 'all'\n[modes.demo]\n"), false},
		{"inline tables are closed", []byte("modes = {demo = {}}\n[modes.demo]\nbase = 'all'\n"), false},
		{"invalid mcp key type", []byte("[mcp.enabled]\nserver = 'false'\n"), false},
	} {
		t.Run(tc.name, func(t *testing.T) {
			want, wantErr := parseGo(tc.data, root)
			got, handled := decodeNative(tc.data, root)
			if backend := os.Getenv("AGENTPACK_TEST_PM_PROJECT_MANIFEST"); backend != "" {
				if expect := backend == "native" && tc.decoded; handled != expect {
					t.Fatalf("native dispatch = %t, want %t (Go error %v)", handled, expect, wantErr)
				}
			}
			if handled && (wantErr != nil || !reflect.DeepEqual(got, want)) {
				t.Fatalf("native manifest differs from Go (Go error %v)\nnative %#v\nGo %#v", wantErr, got, want)
			}
			actual, actualErr := parse(tc.data, root)
			genericSyntax := actualErr != nil && wantErr != nil && strings.HasPrefix(actualErr.Error(), "parse agentpack.toml: invalid TOML")
			if !reflect.DeepEqual(actual, want) || !genericSyntax && fmt.Sprint(actualErr) != fmt.Sprint(wantErr) {
				t.Fatalf("manifest differs from Go (errors %v, %v)", actualErr, wantErr)
			}

		})
	}
}

func FuzzNativeProjectManifestParity(f *testing.F) {
	for _, seed := range []string{
		"name = 'demo'\nversion = '0.1.0'\n[dependencies]\n'demo.tool' = {path = 'pkg'}\n",
		"[modes.default]\nbase = 'none'\nenable = ['skill:demo']\n",
		"[mcp.servers]\ntool = {args = ['--local'], env = {NAME = 'value'}, oauth = {callback_port = 5600}}\n[mcp.enabled]\ntool = true\n",
		"[mcp.servers.tool.oauth]\nclient_id = 'demo'\n[mcp]\n[mcp.servers]\n",
	} {
		f.Add([]byte(seed))
	}
	f.Fuzz(func(t *testing.T, data []byte) {
		got, handled := decodeNative(data, "definition")
		if !handled {
			return
		}
		want, err := parseGo(data, "definition")
		if err != nil || !reflect.DeepEqual(got, want) {
			t.Fatalf("native manifest differs from Go: %v\ninput %q\nnative %#v\nGo %#v", err, data, got, want)
		}
	})
}

func BenchmarkParseProjectManifest(b *testing.B) {
	for _, count := range []int{1, 128} {
		b.Run(fmt.Sprint(count), func(b *testing.B) {
			var body strings.Builder
			body.WriteString("name = 'demo'\nversion = '0.0.1'\n[dependencies]\n")
			for i := range count {
				fmt.Fprintf(&body, "'github.com/acme/demo/%d' = { branch = 'main' }\n", i)
			}
			body.WriteString("[modes.default]\nbase = 'all'\n[mcp.servers]\ntool = { command = 'node', args = ['tool.js'] }\n")
			data := []byte(body.String())
			b.ReportAllocs()
			for b.Loop() {
				if _, err := Parse(data); err != nil {
					b.Fatal(err)
				}
			}
		})
	}
}

type fileSchema struct {
	Apps         map[string]AppSpec         `toml:"apps"`
	Env          map[string]any             `toml:"env"`
	Name         string                     `toml:"name"`
	Version      string                     `toml:"version"`
	Description  string                     `toml:"description"`
	Dependencies map[string]any             `toml:"dependencies"`
	MCP          MCPSection                 `toml:"mcp"`
	Modes        map[string]mode.Definition `toml:"modes"`
}

func decodeNative(data []byte, projectRoot string) (*Manifest, bool) {
	manifest, err := parse(data, projectRoot)
	return manifest, err == nil
}

func parseGo(data []byte, projectRoot string) (*Manifest, error) {
	var schema fileSchema
	if err := toml.Unmarshal(data, &schema); err != nil {
		return nil, fmt.Errorf("parse agentpack.toml: %w", err)
	}
	// go-toml assigns string kinds directly and does not call UnmarshalText, so validate here.
	for _, definition := range schema.Modes {
		if definition.Base != "" {
			if err := new(mode.Base).UnmarshalText([]byte(definition.Base)); err != nil {
				return nil, fmt.Errorf("parse agentpack.toml: %w", err)
			}
		}
	}
	applyDefaults(projectRoot, &schema)
	dependencies, err := decodeDependencies(schema.Dependencies)
	if err != nil {
		return nil, err
	}
	config, err := decodeAppConfig(schema.Apps, schema.Env)
	if err != nil {
		return nil, fmt.Errorf("parse agentpack.toml apps: %w", err)
	}
	return &Manifest{
		AppConfig: config,
		Name:      schema.Name, Version: schema.Version, Description: schema.Description,
		Dependencies: dependencies, MCP: schema.MCP,
		Modes: nonnilModes(schema.Modes),
	}, nil
}

func applyDefaults(projectRoot string, schema *fileSchema) {
	if schema.Name == "" {
		schema.Name = filepath.Base(projectRoot)
	}
	if schema.Name == "" || schema.Name == "." {
		schema.Name = "project"
	}
	if schema.Version == "" {
		schema.Version = "0.0.1"
	}
	for name, definition := range schema.Modes {
		definition.ApplyDefaults()
		schema.Modes[name] = definition
	}
}

func nonnilModes(value map[string]mode.Definition) map[string]mode.Definition {
	if value == nil {
		return make(map[string]mode.Definition)
	}
	return value
}

func decodeDependencies(raw map[string]any) (map[string]Dependency, error) {
	dependencies := make(map[string]Dependency, len(raw))
	for module, value := range raw {
		switch value := value.(type) {
		case string:
			dependencies[module] = Dependency{Short: &value}
		case map[string]any:
			table := DependencyTable{}
			for key, rawField := range value {
				field, ok := rawField.(string)
				if !ok {
					return nil, fmt.Errorf("parse agentpack.toml: dependency %q field %q must be a string", module, key)
				}
				switch key {
				case "path":
					table.Path = &field
				case "commit":
					table.Commit = &field
				case "tag":
					table.Tag = &field
				case "branch":
					table.Branch = &field
				case "version":
					table.Version = &field
				default:
					if strings.HasPrefix(module, "library/") {
						return nil, fmt.Errorf("unknown Library dependency field %q", key)
					}
				}
			}
			dependencies[module] = Dependency{Table: &table}
		default:
			return nil, fmt.Errorf("parse agentpack.toml: dependency %q must be a string or table", module)
		}
	}
	return dependencies, nil
}
