package cli

import (
	"cmp"
	"context"
	"fmt"
	"path/filepath"
	"strings"

	"github.com/olegpustovit/agentpack/internal/environment"
	"github.com/olegpustovit/agentpack/internal/environment/definitions"
	"github.com/olegpustovit/agentpack/internal/paths"
	packSync "github.com/olegpustovit/agentpack/internal/sync"
)

func (runner Runner) runEnv(ctx context.Context, definition, workspace string, invocation Invocation) error {
	arguments, mode, quiet := invocation.Args, invocation.Global.Mode, invocation.Global.Quiet
	if len(arguments) == 0 {
		return fmt.Errorf("env requires an action (init|use|bind|unuse|list|status|export|import|restore)")
	}
	action, args := arguments[0], arguments[1:]
	switch action {
	case "init":
		return runner.envInit(args, stringFlag(invocation, "name"), stringFlag(invocation, "dir"), stringFlag(invocation, "from"), quiet)
	case "use", "bind":
		return runner.envUse(cmp.Or(stringFlag(invocation, "project"), workspace), args, quiet)
	case "unuse":
		return runner.envUnuse(workspace, args, quiet)
	case "list":
		if err := noArgs(args); err != nil {
			return err
		}
		return runner.envList(quiet)
	case "status":
		if err := noArgs(args); err != nil {
			return err
		}
		return runner.envStatus(workspace, quiet)
	case "export":
		return runner.envExport(definition, workspace, args, stringFlag(invocation, "from"), quiet)
	case "import":
		return runner.envImport(args, stringFlag(invocation, "name"), stringFlag(invocation, "dir"), quiet)
	case "restore":
		if err := noArgs(args); err != nil {
			return err
		}
		return runner.envRestore(ctx, definition, workspace, mode, quiet)
	default:
		return fmt.Errorf("unknown env action %q", action)
	}
}

func (runner Runner) envInit(args []string, name, dir, from string, quiet bool) error {
	if len(args) == 1 && name == "" {
		name = args[0]
		args = args[1:]
	}
	if err := noArgs(args); err != nil {
		return err
	}
	if name == "" && dir == "" {
		return fmt.Errorf("env init requires a name or --dir")
	}
	created, err := definitions.Init(name, dir, from)
	if err != nil {
		return err
	}
	if !quiet {
		fmt.Fprintf(runner.Stdout, "Created external environment at %s\n", created)
	}
	return nil
}

func (runner Runner) envUse(workspace string, args []string, quiet bool) error {
	if len(args) != 1 {
		return fmt.Errorf("env use requires an environment name or path")
	}
	definition, err := definitions.ResolveRef(args[0])
	if err != nil {
		return err
	}
	workspace, err = filepath.Abs(workspace)
	if err != nil {
		return err
	}
	binding := environment.Binding{
		Environment:    filepath.Base(definition),
		DefinitionRoot: definition,
		WorkspaceRoot:  workspace,
	}
	if err := environment.SaveBinding(binding); err != nil {
		return err
	}
	if !quiet {
		fmt.Fprintf(runner.Stdout, "Bound workspace %s -> %s\n", workspace, definition)
	}
	return nil
}

func (runner Runner) envUnuse(workspace string, args []string, quiet bool) error {
	if err := noArgs(args); err != nil {
		return err
	}
	if err := environment.ClearBinding(workspace); err != nil {
		return err
	}
	if !quiet {
		fmt.Fprintf(runner.Stdout, "Cleared environment binding for %s\n", workspace)
	}
	return nil
}

func (runner Runner) envList(quiet bool) error {
	names, err := definitions.List()
	if err != nil {
		return err
	}
	if quiet {
		return nil
	}
	root, _ := definitions.Root()
	if len(names) == 0 {
		fmt.Fprintf(runner.Stdout, "No environments under %s\n", root)
		return nil
	}
	fmt.Fprintln(runner.Stdout, "NAME\tPATH")
	for _, name := range names {
		dir, _ := definitions.Dir(name)
		fmt.Fprintf(runner.Stdout, "%s\t%s\n", name, dir)
	}
	return nil
}

func (runner Runner) envStatus(workspace string, quiet bool) error {
	binding, found, err := environment.LoadBinding(workspace)
	if err != nil {
		return err
	}
	if quiet {
		return nil
	}
	home, _ := paths.UserAgentpackHome()
	fmt.Fprintf(runner.Stdout, "workspace\t%s\n", workspace)
	fmt.Fprintf(runner.Stdout, "agentpack_home\t%s\n", home)
	if !found {
		fmt.Fprintln(runner.Stdout, "binding\t(none)")
		return nil
	}
	fmt.Fprintf(runner.Stdout, "environment\t%s\n", binding.Environment)
	fmt.Fprintf(runner.Stdout, "definition_root\t%s\n", binding.DefinitionRoot)
	return nil
}

func (runner Runner) envExport(definition, workspace string, args []string, from string, quiet bool) (err error) {
	if from != "" {
		definition, err = definitions.ResolveRef(from)
		if err != nil {
			return err
		}
	}
	if definition == "" {
		root, err := paths.ResolveProjectRoot(workspace)
		if err != nil {
			return fmt.Errorf("env export needs a bound environment, --from, or a project with agentpack.toml: %w", err)
		}
		definition = root
	}
	if len(args) != 1 {
		return fmt.Errorf("env export requires a destination bundle path")
	}
	if err := definitions.ExportBundle(definition, args[0]); err != nil {
		return err
	}
	if !quiet {
		fmt.Fprintf(runner.Stdout, "Exported %s -> %s\n", definition, args[0])
		fmt.Fprintln(runner.Stdout, "Includes manifest, unchanged lock, optional contract and checksums; excludes cache, bindings, receipts, auth and history. Review definitions before sharing.")
	}
	return nil
}

func (runner Runner) envImport(args []string, name, dir string, quiet bool) (err error) {
	if len(args) != 1 {
		return fmt.Errorf("env import requires a bundle path")
	}
	if dir == "" {
		if name == "" {
			base := strings.TrimSuffix(filepath.Base(args[0]), ".bundle")
			base = strings.TrimSuffix(base, ".tar.gz")
			base = strings.TrimSuffix(base, ".tgz")
			name = base
		}
		dir, err = definitions.Dir(name)
		if err != nil {
			return err
		}
	}
	imported, err := definitions.ImportBundle(args[0], dir)
	if err != nil {
		return err
	}
	if !quiet {
		fmt.Fprintf(runner.Stdout, "Imported bundle into %s\n", imported)
	}
	return nil
}

func (runner Runner) envRestore(ctx context.Context, definition, workspace, mode string, quiet bool) error {
	strict := definition != workspace
	if err := runner.Service.RestoreFrozenOptions(ctx, definition, packSync.SyncOptions{
		Mode: mode, WorkspaceRoot: workspace, StrictExternal: strict,
	}); err != nil {
		return err
	}
	if !quiet {
		fmt.Fprintf(runner.Stdout, "Restored locked cache + staging for %s (pack.lock unchanged)\n", definition)
	}
	return nil
}
