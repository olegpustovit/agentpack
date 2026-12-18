package opencode

import (
	"bytes"
	"context"
	"encoding/json"
	"fmt"
	"maps"
	"net/url"
	"os"
	"os/exec"
	"path/filepath"
	"regexp"
	"slices"
	"strconv"
	"strings"
	"sync"
	"time"

	base "github.com/olegpustovit/agentpack/internal/harness"
	"github.com/olegpustovit/agentpack/internal/mcp"
	"github.com/olegpustovit/agentpack/internal/native"
	"github.com/olegpustovit/agentpack/internal/paths"
	"github.com/tailscale/hujson"
)

const instructionsFile = "agentpack-no-attribution.md"

func New() base.Harness {
	return base.Harness{Target: base.OpenCode, Artifacts: &artifactLayout, ProjectSkillRoot: ".opencode/skills", Root: stagedRoot, Setup: prepare, ProjectMCP: planMCP, ProjectLSP: planLSP, Guidance: injectGuidance, AfterStage: finalizeSources, Check: verify, Launch: launch, LaunchACP: acpLaunch, CrewDeliveryEcho: true, CodeMode: true, Capability: Capability, LaunchInputs: launchInputs, Inheritance: base.Inheritance{
		Note:  "OpenCode keeps its native config root; agentpack composes pack assets with native config and plugins",
		Paths: inheritedConfigPaths,
		Seed:  inheritedConfigSeed,
	}}
}

type planCall func(uint32, ...string) []string

var nativePlan = base.NativePlanFor(base.OpenCode)

const (
	opLaunch        uint32 = 5
	opLogin         uint32 = 6
	opAccount       uint32 = 7
	opChildUpdates  uint32 = 8
	opCodeModeTools uint32 = 9
)

const (
	setConfigDir = 1 << iota
	readPackConfig
	setInlineConfig
	mergeInlineSkills
)

func launchPolicy(major int, alternate, yolo, codeMode bool, plan planCall) uint64 {
	if fields := plan(opLaunch, strconv.Itoa(major), strconv.FormatBool(alternate), strconv.FormatBool(yolo), strconv.FormatBool(codeMode)); len(fields) == 1 {
		if flags, err := strconv.ParseUint(fields[0], 16, 4); err == nil {
			return flags
		}
	}
	var flags uint64
	if major != 1 && major != 2 {
		flags |= setConfigDir
	}
	if major == 1 || alternate {
		flags |= readPackConfig
	}
	if flags&readPackConfig != 0 || yolo || codeMode {
		flags |= setInlineConfig
	}
	if major == 2 {
		flags |= mergeInlineSkills
	}
	return flags
}

func launch(ctx base.LaunchContext) (*exec.Cmd, func() error, error) {
	return launchWithPlan(ctx, nativePlan)
}

func launchWithPlan(ctx base.LaunchContext, plan planCall) (*exec.Cmd, func() error, error) {
	major := nativeMajor()
	if major < 0 {
		return nil, nil, fmt.Errorf("unsupported OpenCode major version; use a tested OpenCode 1 or 2 release")
	}
	root, err := StagingDir(ctx.ProjectRoot, ctx.Mode.Name())
	if err != nil {
		return nil, nil, err
	}
	binary, err := base.OpenCode.Resolve()
	if err != nil {
		return nil, nil, err
	}
	command := exec.Command(binary, ctx.Arguments...)
	configPath := packConfigPathForMajor(root, major)
	policy := launchPolicy(major, configPath != filepath.Join(root, "opencode.json"), ctx.Yolo, ctx.CodeMode, plan)
	flags := plan(1)
	if len(flags) != 2 {
		flags = []string{"OPENCODE_CONFIG_DIR=", "OPENCODE_CONFIG_CONTENT="}
	}
	command.Env = os.Environ()
	if policy&setConfigDir != 0 {
		command.Env = append(command.Env, flags[0]+root)
	}
	if policy&setInlineConfig != 0 {
		value := make(map[string]any)
		if policy&readPackConfig != 0 {
			data, err := os.ReadFile(configPath)
			if err != nil {
				return nil, nil, err
			}
			decoder := json.NewDecoder(bytes.NewReader(data))
			decoder.UseNumber()
			if err := decoder.Decode(&value); err != nil {
				return nil, nil, err
			}
			if value == nil {
				return nil, nil, fmt.Errorf("generated OpenCode config must be an object")
			}
			for _, key := range []string{"plugin", "instructions"} {
				if list, ok := value[key].([]any); ok {
					for i, item := range list {
						if path, ok := item.(string); ok && !filepath.IsAbs(path) && !strings.Contains(path, ":") {
							abs := filepath.Join(root, path)
							if key == "plugin" {
								urlPath := filepath.ToSlash(abs)
								if !strings.HasPrefix(urlPath, "/") {
									urlPath = "/" + urlPath
								}
								list[i] = (&url.URL{Scheme: "file", Path: urlPath}).String()
							} else {
								list[i] = abs
							}
						}
					}
				}
			}
		}
		var placeholders map[string]string
		if content := os.Getenv("OPENCODE_CONFIG_CONTENT"); content != "" {
			reserved, err := json.Marshal(value)
			if err != nil {
				return nil, nil, err
			}
			content, placeholders = protectInlineVariables(content, string(reserved))
			standard, err := hujson.Standardize([]byte(content))
			if err != nil {
				return nil, nil, fmt.Errorf("parse OPENCODE_CONFIG_CONTENT: %w", err)
			}
			var user map[string]any
			decoder := json.NewDecoder(bytes.NewReader(standard))
			decoder.UseNumber()
			if err := decoder.Decode(&user); err != nil {
				return nil, nil, fmt.Errorf("parse OPENCODE_CONFIG_CONTENT: %w", err)
			}
			if user == nil {
				return nil, nil, fmt.Errorf("OPENCODE_CONFIG_CONTENT must be an object")
			}
			if policy&mergeInlineSkills != 0 {
				mergeSkills(value, user)
			}
			mergeInline(value, user)
		}
		if ctx.Yolo {
			value["permission"] = "allow"
			if _, present := value["permissions"]; present {
				value["permissions"] = []map[string]string{{"action": "*", "resource": "*", "effect": "allow"}}
			}
		}
		if ctx.CodeMode {
			servers, err := base.StagedCodeServers(ctx, base.OpenCode)
			if err != nil {
				return nil, nil, err
			}
			tools := plan(opCodeModeTools)
			if len(tools) == 0 {
				tools = codeModeReplaced
			}
			value["permission"] = codeModePermission(value["permission"], slices.Collect(maps.Keys(servers)), tools)
		}
		content, err := json.Marshal(value)
		if err != nil {
			return nil, nil, err
		}
		for placeholder, original := range placeholders {
			encoded, _ := json.Marshal(placeholder)
			content = bytes.ReplaceAll(content, encoded, []byte(original))
		}
		command.Env = append(command.Env, flags[1]+string(content))
	}
	// OpenCode gives its model the lsp tool only with this variable set;
	// a package's language servers are staged so that the agent uses them.
	if _, set := os.LookupEnv("OPENCODE_EXPERIMENTAL_LSP_TOOL"); !set && stagesLSP(configPath) {
		command.Env = append(command.Env, "OPENCODE_EXPERIMENTAL_LSP_TOOL=true")
	}
	return command, base.Done, nil
}

func stagedRoot(ctx base.StageContext) (string, error) {
	return ctx.StagingSubdir("opencode")
}

func prepare(ctx base.StageContext) error {
	if nativeMajor() < 0 {
		return fmt.Errorf("unsupported OpenCode major version; use a tested OpenCode 1 or 2 release")
	}
	root, err := stagedRoot(ctx)
	if err != nil {
		return err
	}
	if err := os.MkdirAll(root, 0o755); err != nil {
		return err
	}
	home, err := os.UserHomeDir()
	if err == nil {
		major := nativeMajor()
		var entries []string
		if major == 0 {
			entries = append(entries, "opencode.json", "agents", "commands", "modes", "skills")
		}
		if major == 0 {
			entries = append(entries, "plugins")
		}
		source, err := userConfigRoot(home, major)
		if err != nil {
			return err
		}
		if err := separateUserConfig(source, root); err != nil {
			return err
		}
		if major == 1 && os.Getenv("OPENCODE_CONFIG_DIR") != "" {
			if err := separateUserConfig(os.Getenv("OPENCODE_CONFIG_DIR"), root); err != nil {
				return err
			}
		}
		if err := native.CopyStageSeed(source, root, entries); err != nil {
			return err
		}
	}
	configPath := packConfigPath(root)
	if _, err := os.Stat(configPath); os.IsNotExist(err) {
		if err := writeConfig(configPath, map[string]any{"$schema": "https://opencode.ai/config.json"}); err != nil {
			return err
		}
	}
	if !keepAttribution() {
		return forceAttributionOff(root)
	}
	return nil
}

func separateUserConfig(source, staged string) error {
	source, err := filepath.EvalSymlinks(source)
	if os.IsNotExist(err) {
		return nil
	}
	if err != nil {
		return fmt.Errorf("inspect OpenCode config directory: %w", err)
	}
	staged, err = filepath.EvalSymlinks(staged)
	if err != nil {
		return err
	}
	for _, pair := range [][2]string{{source, staged}, {staged, source}} {
		if relative, err := filepath.Rel(pair[0], pair[1]); err == nil && filepath.IsLocal(relative) {
			return fmt.Errorf("OpenCode config directory overlaps agentpack staging: %s", source)
		}
	}
	return nil
}

func userConfigRoot(home string, major int) (string, error) {
	if major == 2 && os.Getenv("OPENCODE_CONFIG_DIR") != "" {
		return filepath.Abs(os.Getenv("OPENCODE_CONFIG_DIR"))
	}
	config := os.Getenv("XDG_CONFIG_HOME")
	if config == "" {
		config = filepath.Join(home, ".config")
	}
	return filepath.Abs(filepath.Join(config, "opencode"))
}

var versionCache sync.Map

func nativeMajor() int {
	binary, err := base.OpenCode.Resolve()
	if err != nil {
		return 0
	}
	info, err := os.Stat(binary)
	if err != nil {
		return 0
	}
	key := fmt.Sprintf("%s\x00%d\x00%d", binary, info.Size(), info.ModTime().UnixNano())
	if cached, ok := versionCache.Load(key); ok {
		return cached.(int)
	}
	ctx, cancel := context.WithTimeout(context.Background(), 3*time.Second)
	defer cancel()
	output, err := exec.CommandContext(ctx, binary, "--version").Output()
	if err != nil {
		return 0
	}
	version := strings.TrimPrefix(strings.TrimSpace(string(output)), "opencode v")
	major := 0
	if strings.HasPrefix(version, "1.") {
		major = 1
	} else if strings.HasPrefix(version, "2.") {
		major = 2
	} else {
		var vmajor, vminor, vpatch int
		if count, _ := fmt.Sscanf(version, "%d.%d.%d", &vmajor, &vminor, &vpatch); count == 3 {
			major = -1
		}
	}
	versionCache.Store(key, major)
	return major
}

func forceAttributionOff(root string) error {
	if err := os.WriteFile(filepath.Join(root, instructionsFile), []byte(base.NoAttributionBody), 0o644); err != nil {
		return err
	}
	path := packConfigPath(root)
	seed, err := base.ReadMCPSeed(path)
	if err != nil {
		return err
	}
	data, err := AttributionData(seed)
	if err != nil {
		return err
	}
	return os.WriteFile(path, data, 0o644)
}

func AttributionData(seed []byte) ([]byte, error) {
	value := make(map[string]any)
	if len(seed) != 0 {
		standard, err := hujson.Standardize(append(seed, '\n'))
		if err != nil {
			return nil, err
		}
		if err := json.Unmarshal(standard, &value); err != nil {
			return nil, err
		}
	}
	instructions, _ := value["instructions"].([]any)
	found := false
	for _, instruction := range instructions {
		if instruction == instructionsFile {
			found = true
		}
	}
	if !found {
		instructions = append(instructions, instructionsFile)
	}
	value["instructions"] = instructions
	data, err := json.MarshalIndent(value, "", "  ")
	return append(data, '\n'), err
}

func planMCP(entries mcp.Entries, ctx base.StageContext) (base.MCPProjection, error) {
	root, err := stagedRoot(ctx)
	if err != nil {
		return base.MCPProjection{}, err
	}
	if nativeMajor() == 1 || nativeMajor() == 2 {
		return planNativeMCP(entries, ctx, root)
	}
	seedPath := filepath.Join(root, "opencode.json")
	if ctx.StagedRoots[base.OpenCode] == "" {
		if home, err := os.UserHomeDir(); err == nil {
			userRoot, err := userConfigRoot(home, nativeMajor())
			if err != nil {
				return base.MCPProjection{}, err
			}
			seedPath = filepath.Join(userRoot, "opencode.json")
		}
	}
	seed, err := base.ReadMCPSeed(seedPath)
	if err != nil {
		return base.MCPProjection{}, err
	}
	if ctx.StagedRoots == nil && !keepAttribution() {
		seed, err = AttributionData(seed)
		if err != nil {
			return base.MCPProjection{}, err
		}
	}
	inputPath := seedPath
	if ctx.StagedRoots[base.OpenCode] != "" {
		if home, err := os.UserHomeDir(); err == nil {
			userRoot, err := userConfigRoot(home, nativeMajor())
			if err != nil {
				return base.MCPProjection{}, err
			}
			inputPath = filepath.Join(userRoot, "opencode.json")
		}
	}
	input, err := base.ReadMCPInput(inputPath)
	if err != nil {
		return base.MCPProjection{}, err
	}
	inputs := []base.MCPProjectedInput{input}
	if nativeMajor() == 2 {
		jsonc, err := base.ReadMCPInput(filepath.Join(filepath.Dir(inputPath), "opencode.jsonc"))
		if err != nil {
			return base.MCPProjection{}, err
		}
		inputs = append(inputs, jsonc)
	}
	data, warnings, shadowed, err := MergeMCPData(seed, entries)
	if err != nil {
		return base.MCPProjection{}, err
	}
	return base.NewMCPProjection(entries, base.MCPProjectedFile{
		Path: filepath.Join(root, "opencode.json"), Contents: data, Scope: "mcp",
		MergeOrder: base.MCPMergeOrder("user config (existing names win)"),
	}, warnings, shadowed, inputs)
}
func injectGuidance(blob string, ctx base.StageContext) error {
	root, err := stagedRoot(ctx)
	if err != nil {
		return err
	}
	return base.WriteGuidance(filepath.Join(root, "AGENTS.md"), blob)
}
func verify(ctx base.StageContext) error {
	root, err := stagedRoot(ctx)
	if err != nil {
		return err
	}
	info, err := os.Stat(root)
	if err != nil || !info.IsDir() {
		return fmt.Errorf("opencode staging missing %s", root)
	}
	return nil
}
func keepAttribution() bool {
	switch os.Getenv("AGENTPACK_KEEP_ATTRIBUTION") {
	case "1", "true", "yes":
		return true
	default:
		return false
	}
}

func writeConfig(path string, value any) error {
	data, err := json.MarshalIndent(value, "", "  ")
	if err != nil {
		return err
	}
	return os.WriteFile(path, data, 0o644)
}

// stagesLSP says whether the staged opencode.json names a language server.
func stagesLSP(path string) bool {
	data, err := os.ReadFile(path)
	if err != nil {
		return false
	}
	standard, err := hujson.Standardize(append(data, '\n'))
	if err != nil {
		return false
	}
	var config struct {
		LSP map[string]json.RawMessage `json:"lsp"`
	}
	return json.Unmarshal(standard, &config) == nil && len(config.LSP) != 0
}

func packConfigPath(root string) string {
	return packConfigPathForMajor(root, nativeMajor())
}

func packConfigPathForMajor(root string, major int) string {
	if major == 2 {
		return filepath.Join(root, "agentpack-config.json")
	}
	if major == 1 && os.Getenv("OPENCODE_CONFIG_DIR") != "" {
		home, err := os.UserHomeDir()
		if err == nil {
			global, err := userConfigRoot(home, 1)
			custom, absErr := filepath.Abs(os.Getenv("OPENCODE_CONFIG_DIR"))
			if err == nil && absErr == nil && filepath.Clean(global) != filepath.Clean(custom) && !base.DurablePathMatches(global, custom) {
				return filepath.Join(root, "agentpack-config.json")
			}
		}
	}
	return filepath.Join(root, "opencode.json")
}

func mergeInline(dst, src map[string]any) {
	for key, value := range src {
		if nested, ok := value.(map[string]any); ok {
			if target, ok := dst[key].(map[string]any); ok {
				mergeInline(target, nested)
				continue
			}
		}
		if key == "instructions" || key == "plugin" {
			if incoming, ok := value.([]any); ok {
				if existing, ok := dst[key].([]any); ok {
					dst[key] = append(existing, incoming...)
					continue
				}
			}
		}
		dst[key] = value
	}
}

func mergeSkills(dst, src map[string]any) {
	pack, ok := dst["skills"].(map[string]any)
	if !ok {
		return
	}
	paths, ok := pack["paths"].([]any)
	if !ok {
		return
	}
	switch skills := src["skills"].(type) {
	case []any:
		src["skills"] = append(paths, skills...)
	case map[string]any:
		if incoming, ok := skills["paths"].([]any); ok {
			skills["paths"] = append(paths, incoming...)
		}
	}
}

// protectInlineVariables leaves unquoted native substitutions for OpenCode to expand.
func protectInlineVariables(input, reserved string) (string, map[string]string) {
	replacements := make(map[string]string)
	var out strings.Builder
	quoted, escaped, lineComment, blockComment := false, false, false, false
	for i := 0; i < len(input); {
		c := input[i]
		if lineComment {
			out.WriteByte(c)
			i++
			if c == '\n' {
				lineComment = false
			}
			continue
		}
		if blockComment {
			if c == '*' && i+1 < len(input) && input[i+1] == '/' {
				out.WriteString("*/")
				i += 2
				blockComment = false
			} else {
				out.WriteByte(c)
				i++
			}
			continue
		}
		if quoted {
			out.WriteByte(c)
			i++
			if escaped {
				escaped = false
			} else if c == '\\' {
				escaped = true
			} else if c == '"' {
				quoted = false
			}
			continue
		}
		if c == '"' {
			quoted = true
			out.WriteByte(c)
			i++
			continue
		}
		if c == '/' && i+1 < len(input) && (input[i+1] == '/' || input[i+1] == '*') {
			lineComment = input[i+1] == '/'
			blockComment = !lineComment
			out.WriteString(input[i : i+2])
			i += 2
			continue
		}
		if c == '{' && (strings.HasPrefix(input[i:], "{env:") || strings.HasPrefix(input[i:], "{file:")) {
			if end := strings.IndexByte(input[i:], '}'); end >= 0 {
				token := input[i : i+end+1]
				marker := fmt.Sprintf("__agentpack_inline_variable_%d__", len(replacements))
				for strings.Contains(input, marker) || strings.Contains(reserved, marker) {
					marker += "_"
				}
				replacements[marker] = token
				encoded, _ := json.Marshal(marker)
				out.Write(encoded)
				i += end + 1
				continue
			}
		}
		out.WriteByte(c)
		i++
	}
	return out.String(), replacements
}

func StagingDir(projectRoot, modeName string) (string, error) {
	return paths.StagingSubdir(projectRoot, modeName, "opencode")
}

// codeModeReplaced are the OpenCode tools code mode scripts replace; edit also covers write and
// apply_patch. OpenCode leaves a tool its permission denies out of the model's tool list.
var codeModeReplaced = []string{"bash", "read", "glob", "grep", "list", "edit"}

var openCodeMCPName = regexp.MustCompile(`[^a-zA-Z0-9_-]`)

// codeModePermission denies the replaced tools and the MCP servers scripts reach, on top of the
// configured permission (a single action or an object of rules, where the last match wins).
func codeModePermission(configured any, servers, tools []string) map[string]any {
	permission, ok := configured.(map[string]any)
	if !ok {
		permission = map[string]any{}
		if action, ok := configured.(string); ok {
			permission["*"] = action
		}
	}
	for _, tool := range tools {
		permission[tool] = "deny"
	}
	for _, server := range servers {
		permission[openCodeMCPName.ReplaceAllString(server, "_")+"_*"] = "deny"
	}
	return permission
}
