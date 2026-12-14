package omp

import (
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"strconv"

	base "github.com/olegpustovit/agentpack/internal/harness"
)

func New() base.Harness {
	return base.Harness{Target: base.OMP, Artifacts: &artifactLayout, Root: stagedRoot, Setup: prepare, ProjectMCP: planMCP, ProjectLSP: planLSP, Guidance: injectGuidance, Check: verify, Launch: launch, LaunchACP: acpLaunch, CodeMode: true, LaunchInputs: launchInputs, Inheritance: base.Inheritance{
		Note:  "OMP uses an additive --plugin-dir and keeps native profile settings, credentials, sessions and project discovery",
		Paths: ConfigInputs,
	}}
}

func stagedRoot(ctx base.StageContext) (string, error) {
	return ctx.StagingSubdir("omp")
}

func prepare(ctx base.StageContext) error {
	root, err := stagedRoot(ctx)
	if err != nil {
		return err
	}
	for _, directory := range []string{".claude-plugin", ".omp-plugin"} {
		manifest := filepath.Join(root, directory, "plugin.json")
		if err := os.MkdirAll(filepath.Dir(manifest), 0o755); err != nil {
			return err
		}
		if err := os.WriteFile(manifest, []byte(`{"name":"agentpack-bundle"}`), 0o644); err != nil {
			return err
		}
	}
	switch os.Getenv("AGENTPACK_KEEP_ATTRIBUTION") {
	case "1", "true", "yes":
		return nil
	}
	return injectGuidance("", ctx)
}

func injectGuidance(blob string, ctx base.StageContext) error {
	root, err := stagedRoot(ctx)
	if err != nil {
		return err
	}
	path := filepath.Join(root, "rules", "agentpack-guidance.md")
	if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
		return err
	}
	if _, err := os.Stat(path); os.IsNotExist(err) {
		if err := os.WriteFile(path, []byte("---\nalwaysApply: true\n---\n"), 0o644); err != nil {
			return err
		}
	} else if err != nil {
		return err
	}
	switch os.Getenv("AGENTPACK_KEEP_ATTRIBUTION") {
	case "1", "true", "yes":
	default:
		blob = base.NoAttributionBody + "\n" + blob
	}
	return base.WriteGuidance(path, blob)
}

func verify(ctx base.StageContext) error {
	root, err := stagedRoot(ctx)
	if err != nil {
		return err
	}
	for _, name := range []string{".claude-plugin/plugin.json", ".omp-plugin/plugin.json"} {
		if _, err := os.Stat(filepath.Join(root, name)); err != nil {
			return fmt.Errorf("OMP bundle missing %s: %w", name, err)
		}
	}
	return nil
}

type planCall func(uint32, ...string) []string

var nativePlan = base.NativePlanFor(base.OMP)

const (
	opLaunch  uint32 = 7
	opLogin   uint32 = 8
	opAccount uint32 = 9
)

func launch(ctx base.LaunchContext) (*exec.Cmd, func() error, error) {
	return launchWithPlan(ctx, "terminal", nativePlan)
}

func launchWithPlan(ctx base.LaunchContext, kind string, plan planCall) (*exec.Cmd, func() error, error) {
	root, err := stagedRoot(base.StageContext{ProjectRoot: ctx.ProjectRoot, Mode: ctx.Mode})
	if err != nil {
		return nil, nil, err
	}
	binary, err := base.OMP.Resolve()
	if err != nil {
		return nil, nil, err
	}
	overlay, err := OverlayPath()
	if err != nil {
		overlay = ""
	} else if _, err := os.Stat(overlay); err != nil {
		overlay = ""
	}
	argv := ctx.Arguments
	if kind != "terminal" {
		argv = nil
	}
	if fields := plan(opLaunch, append([]string{kind, root, overlay, strconv.FormatBool(ctx.Yolo)}, argv...)...); len(fields) >= 3 && fields[0] == "plan" {
		return exec.Command(binary, fields[1:]...), base.Done, nil
	}
	if kind != "terminal" {
		argv = acpArguments(ctx, plan)
	}
	flags := plan(1)
	if len(flags) != 3 {
		flags = []string{"--plugin-dir", "--config", "--yolo"}
	}
	args := []string{flags[0], root}
	// Before the caller's arguments: --config is repeatable and later overlays win.
	if overlay != "" && !slices.Contains(argv, overlay) {
		args = append(args, flags[1], overlay)
	}
	if ctx.Yolo {
		args = append(args, flags[2])
	}
	args = append(args, argv...)
	return exec.Command(binary, args...), base.Done, nil
}

func launchInputs(_, workspace string) (string, error) {
	return base.FingerprintFiles(ConfigInputs(workspace))
}
