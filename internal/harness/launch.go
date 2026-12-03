package harness

import (
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"strings"

	"github.com/olegpustovit/agentpack/internal/mcp"
	"github.com/olegpustovit/agentpack/internal/paths"
)

// Resolve locates the target's native CLI, honoring its environment override.
func (target Target) Resolve() (string, error) { return ResolveBinary(target.Binary()) }

func ResolveBinary(environment, fallback string) (string, error) {
	program := strings.TrimSpace(os.Getenv(environment))
	if program == "" {
		program = fallback
	}
	if filepath.IsAbs(program) || strings.ContainsAny(program, "/\\") {
		info, err := os.Stat(program)
		if err != nil || !info.Mode().IsRegular() {
			return "", fmt.Errorf("could not find %q", program)
		}
		return program, nil
	}
	path, err := exec.LookPath(program)
	if err != nil {
		return "", fmt.Errorf("could not find %q: %w", program, err)
	}
	return path, nil
}
func HasFlagValue(arguments []string, flag string) bool {
	prefix := flag + "="
	for index, argument := range arguments {
		if strings.HasPrefix(argument, prefix) || (argument == flag && index+1 < len(arguments)) {
			return true
		}
	}
	return false
}
func HasAny(arguments []string, values ...string) bool {
	for _, argument := range arguments {
		for _, value := range values {
			if argument == value {
				return true
			}
		}
	}
	return false
}
func WorkspaceRoot(projectRoot string) string {
	cwd, err := os.Getwd()
	if err != nil {
		return projectRoot
	}
	if canonical, err := filepath.EvalSymlinks(cwd); err == nil {
		return canonical
	}
	return cwd
}
func PrependOnce(arguments []string, flag string, aliases ...string) []string {
	if HasAny(arguments, append([]string{flag}, aliases...)...) {
		return arguments
	}
	return append([]string{flag}, arguments...)
}

// StagedCodeServers are the MCP servers staging gave target, which a code mode chat reaches from
// scripts instead.
func StagedCodeServers(ctx LaunchContext, target Target) (map[string]mcp.CodeServer, error) {
	plugins, err := paths.StagingPluginsDirForMode(ctx.ProjectRoot, ctx.Mode.Name())
	if err != nil {
		return nil, err
	}
	data, err := os.ReadFile(filepath.Join(plugins, paths.StagedAgentpackBundleName, mcp.CodeServersFile))
	if os.IsNotExist(err) {
		return nil, nil
	}
	if err != nil {
		return nil, err
	}
	var targets map[Target]map[string]mcp.CodeServer
	if err := json.Unmarshal(data, &targets); err != nil {
		return nil, errors.New("invalid staged code mode MCP servers")
	}
	return targets[target], nil
}
