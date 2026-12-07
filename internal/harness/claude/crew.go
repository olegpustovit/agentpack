package claude

import (
	"errors"
	"path/filepath"

	"github.com/olegpustovit/agentpack/internal/crew"
	base "github.com/olegpustovit/agentpack/internal/harness"
)

func launchCrew(ctx base.LaunchContext) (base.ACPLaunch, error) {
	setup := ctx.Crew
	if !filepath.IsAbs(setup.Adapter) || !filepath.IsAbs(setup.Claude) || !filepath.IsAbs(setup.Home) || setup.OAuthToken == "" {
		return base.ACPLaunch{}, errors.New("approved Claude runtime and credential required")
	}
	cmd := base.ACPAdapterCommand(setup.Adapter)
	if !filepath.IsAbs(cmd.Path) {
		return base.ACPLaunch{}, errors.New("approved ACP adapter command must be absolute")
	}
	cmd.Env = []string{
		"HOME=" + setup.Home,
		"USERPROFILE=" + setup.Home,
		"CLAUDE_CONFIG_DIR=" + setup.Home,
		"XDG_CONFIG_HOME=" + setup.Home,
		"XDG_CACHE_HOME=" + setup.Home,
		"XDG_DATA_HOME=" + setup.Home,
		"TMPDIR=" + setup.Home,
		"TEMP=" + setup.Home,
		"TMP=" + setup.Home,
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
