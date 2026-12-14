package cli

import (
	"context"
	"fmt"
	"os"
	"path/filepath"

	"github.com/olegpustovit/agentpack/internal/gateway/projectartifacts"
	"github.com/olegpustovit/agentpack/internal/paths"
)

func (runner Runner) runPack(ctx context.Context, invocation Invocation) (int, error) {
	action := first(invocation.Args)
	if len(invocation.Args) > 1 || action != "" && action != "eject" && action != "fold" {
		return 2, fmt.Errorf("expected pack, pack eject, or pack fold")
	}
	home, err := paths.UserAgentpackHome()
	if err != nil {
		return 1, err
	}
	workspace := firstNonEmpty(invocation.Global.WorkspaceRoot, invocation.Global.ProjectRoot)
	if workspace == "" {
		workspace, err = os.Getwd()
		if err != nil {
			return 1, err
		}
	}
	workspace, err = filepath.Abs(workspace)
	if err != nil {
		return 1, err
	}
	key, pack, checkouts, err := projectartifacts.LocalProjectPack(ctx, home, workspace, action)
	if err != nil {
		return 1, err
	}
	if !invocation.Global.Quiet {
		fmt.Fprintf(runner.Stdout, "Key: %s\nLocation: %s (%s)\nDefinition root: %s\nCheckouts:\n", key, pack.Location, pack.State, pack.DefinitionRoot)
		for _, checkout := range checkouts {
			fmt.Fprintln(runner.Stdout, "  "+checkout)
		}
	}
	return 0, nil
}
