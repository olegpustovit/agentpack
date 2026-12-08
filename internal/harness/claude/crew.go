package claude

import (
	"context"
	"errors"
	"fmt"
	"os/exec"
	"path/filepath"
	"strings"
	"time"

	"github.com/olegpustovit/agentpack/internal/crew"
	base "github.com/olegpustovit/agentpack/internal/harness"
)

// ProvisionCrew resolves the pinned adapter through the verified cache and extracts only the
// authorized access token. The rotating refresh token and any MCP grants stay with the dispatcher.
func ProvisionCrew(ctx context.Context, credential []byte) (string, string, string, error) {
	token, err := crewAccessToken(credential)
	if err != nil {
		return "", "", "", err
	}
	native, err := claudeCodeExecutable()
	if err != nil {
		return "", "", "", fmt.Errorf("resolve native Claude for crew: %w", err)
	}
	native, err = filepath.EvalSymlinks(native)
	if err != nil {
		return "", "", "", fmt.Errorf("resolve native Claude for crew: %w", err)
	}
	if _, err := exec.LookPath(native); err != nil || !filepath.IsAbs(native) {
		return "", "", "", errors.New("crew requires an absolute native Claude executable")
	}
	adapter, err := base.EnsureACPAdapterExecutable(ctx, claudeACPPackage)
	if err != nil {
		return "", "", "", fmt.Errorf("prepare pinned Claude ACP adapter for crew: %w", err)
	}
	adapter, err = filepath.EvalSymlinks(adapter)
	if err != nil {
		return "", "", "", fmt.Errorf("resolve pinned Claude ACP adapter for crew: %w", err)
	}
	return adapter, native, token, nil
}

func crewAccessToken(data []byte) (string, error) {
	if len(data) > 1<<20 {
		return "", errors.New("crew Claude credential exceeds the size limit")
	}
	oauth := credentialOAuth(data)
	if oauth.AccessToken == "" || strings.ContainsAny(oauth.AccessToken, "\x00\r\n") {
		return "", errors.New("crew requires an authorized Claude account sign-in")
	}
	if oauth.ExpiresAt > 0 && !time.UnixMilli(int64(oauth.ExpiresAt)).After(time.Now()) {
		return "", errors.New("crew Claude credential is expired")
	}
	return oauth.AccessToken, nil
}

func launchCrew(ctx base.LaunchContext) (base.ACPLaunch, error) {
	setup := ctx.Crew
	if !filepath.IsAbs(setup.Adapter) || !filepath.IsAbs(setup.Claude) || !filepath.IsAbs(setup.Home) || setup.OAuthToken == "" {
		return base.ACPLaunch{}, errors.New("approved Claude runtime and credential required")
	}
	cmd := base.ACPAdapterCommand(setup.Adapter)
	if !filepath.IsAbs(cmd.Path) {
		return base.ACPLaunch{}, errors.New("approved ACP adapter command must be absolute")
	}
	path, err := filepath.EvalSymlinks(cmd.Path)
	if err != nil {
		return base.ACPLaunch{}, fmt.Errorf("resolve crew ACP executable: %w", err)
	}
	cmd.Path = path
	cmd.Env = []string{
		"PATH=/usr/bin:/bin",
		"HOME=" + setup.Home,
		"USERPROFILE=" + setup.Home,
		"CLAUDE_CONFIG_DIR=" + setup.Home,
		"XDG_CONFIG_HOME=" + setup.Home,
		"XDG_CACHE_HOME=" + setup.Home,
		"XDG_DATA_HOME=" + setup.Home,
		"TMPDIR=" + setup.Home,
		"TEMP=" + setup.Home,
		"TMP=" + setup.Home,
		"CLAUDE_CODE_TMPDIR=" + setup.Home,
		"PWD=" + ctx.WorkspaceRoot,
		"CLAUDE_CODE_EXECUTABLE=" + setup.Claude,
		"CLAUDE_CODE_OAUTH_TOKEN=" + setup.OAuthToken,
		"CLAUDE_CODE_DISABLE_AUTO_MEMORY=1",
		"CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1",
	}
	rewrite := rewriteSessionOptions(func(options map[string]any) {
		options["model"] = setup.Model
		options["tools"] = []string{}
		options["settingSources"] = []string{}
		options["skills"] = []string{}
		options["plugins"] = []string{}
		options["strictMcpConfig"] = true
		options["persistSession"] = false
		options["promptSuggestions"] = false
		options["verbatimPrompts"] = true
		options["allowDangerouslySkipPermissions"] = false
		options["allowedTools"] = []string{"mcp__" + crew.MCPName + "__*"}
	})
	return base.ACPLaunch{Cmd: cmd, Rewrite: rewrite}, nil
}
