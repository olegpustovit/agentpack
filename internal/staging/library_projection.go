package staging

import (
	"bytes"
	"fmt"
	"os"
	"path/filepath"

	"github.com/olegpustovit/agentpack/internal/cache"
	"github.com/olegpustovit/agentpack/internal/harness"
	"github.com/olegpustovit/agentpack/internal/lockfile"
	"github.com/olegpustovit/agentpack/internal/paths"
)

// VerifyLibraryProjection checks reviewed bytes against one mode's package plan
// and, after rebuilding, against the files actually present before publication.
func (pipeline Pipeline) VerifyLibraryProjection(pkg lockfile.Package, visible map[string]bool, rebuilt bool) error {
	root, err := cache.EntryDir(pkg.CacheKey)
	if err != nil {
		return err
	}
	var roots []HarnessRoot
	rootByTarget := map[harness.Target]string{}
	ctx := pipeline.context()
	for _, candidate := range pipeline.harnesses() {
		destination, err := candidate.Root(ctx)
		if err != nil {
			return err
		}
		roots = append(roots, HarnessRoot{Target: candidate.Target, Path: destination})
		rootByTarget[candidate.Target] = destination
	}
	plan, err := PlanPackageTree(root, pkg.Module, "", pipeline.Mode, roots, true)
	if err != nil {
		return err
	}
	seen := map[harness.Target]map[string]bool{}
	for _, root := range roots {
		seen[root.Target] = map[string]bool{}
	}
	for _, artifact := range plan.Artifacts {
		expected, ok := visible[artifact.SourceRelative]
		if !ok {
			continue
		}
		if expected == artifact.Omitted || expected && (artifact.OutputPath == "" || len(artifact.Warnings) != 0) {
			return fmt.Errorf("Library artifact changes projection in mode %s", pipeline.Mode.Name())
		}
		seen[artifact.Target][artifact.SourceRelative] = !artifact.Omitted
	}
	// A render can replace the same source's verbatim copy in a native layout.
	type output struct {
		target       harness.Target
		source, path string
	}
	last := make(map[output]int)
	for index, file := range plan.Files {
		last[output{file.Target, file.SourceRelative, file.RelativePath}] = index
	}
	for index, file := range plan.Files {
		expected, ok := visible[file.SourceRelative]
		if !ok {
			continue
		}
		if !expected {
			return fmt.Errorf("Library artifact would become visible in mode %s", pipeline.Mode.Name())
		}
		seen[file.Target][file.SourceRelative] = true
		if !rebuilt || last[output{file.Target, file.SourceRelative, file.RelativePath}] != index {
			continue
		}
		destination := filepath.Join(rootByTarget[file.Target], filepath.FromSlash(file.RelativePath))
		info, err := os.Lstat(destination)
		if err != nil || !info.Mode().IsRegular() {
			return fmt.Errorf("Library artifact is shadowed in mode %s", pipeline.Mode.Name())
		}
		executable, err := paths.PackageExecutable(destination, info.Mode())
		if err != nil {
			return err
		}
		data, err := os.ReadFile(destination)
		if err != nil || !bytes.Equal(data, file.Contents) || executable != (file.ExecuteBits != 0) {
			return fmt.Errorf("Library artifact changes staged output in mode %s", pipeline.Mode.Name())
		}
	}
	for _, files := range seen {
		for file, expected := range visible {
			if expected && !files[file] {
				return fmt.Errorf("Library artifact missing in mode %s", pipeline.Mode.Name())
			}
		}
	}
	return nil
}
