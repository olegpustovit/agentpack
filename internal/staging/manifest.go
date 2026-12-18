package staging

import (
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"sort"
	"strings"

	base "github.com/olegpustovit/agentpack/internal/harness"
	"github.com/olegpustovit/agentpack/internal/native"
	"github.com/olegpustovit/agentpack/internal/paths"
)

// stagedEntry is one staged file as the last sync left it. Project marks a
// hard link to a file under the project's ./.agents/: that file belongs to the
// user, and editing it in place is not a change to staging.
type stagedEntry struct {
	Kind    string `json:"kind"`
	Digest  string `json:"digest"`
	Size    int64  `json:"size"`
	ModTime int64  `json:"mtime"`
	Project bool   `json:"project,omitempty"`
}

type stagedManifest map[base.Target]map[string]stagedEntry

// DriftError lists staged files that differ from what the last sync wrote.
type DriftError struct{ Changes []string }

func (err *DriftError) Error() string {
	return fmt.Sprintf("staged tree does not match the last sync: %s; run `agentpack sync` to rebuild it from the verified cache", strings.Join(err.Changes, "; "))
}

func (err *DriftError) Details() string {
	return "staged tree does not match the last sync\n  " + strings.Join(err.Changes, "\n  ") + "\n  fix       agentpack sync   (rebuilds staging from the verified cache and reports what it replaced)\n"
}

func (err *DriftError) Summary() string {
	return fmt.Sprintf("staged tree does not match the last sync: %d file(s) differ", len(err.Changes))
}

func (pipeline Pipeline) nativeStagedManifest(ctx base.StageContext, hash bool) ([]byte, error) {
	targets := make(map[string]string)
	for _, candidate := range pipeline.harnesses() {
		if root, err := candidate.Root(ctx); err == nil {
			targets[string(candidate.Target)] = root
		}
	}
	names := make([]string, 0, len(targets))
	for name := range targets {
		names = append(names, name)
	}
	sort.Strings(names)
	var roots []byte
	for _, name := range names {
		root := targets[name]
		if strings.IndexByte(root, 0) >= 0 {
			return nil, fmt.Errorf("invalid staged root %q", root)
		}
		roots = append(roots, name...)
		roots = append(roots, 0)
		roots = append(roots, root...)
		roots = append(roots, 0)
	}
	return native.StagedManifest(paths.ProjectDotAgentsDir(pipeline.ProjectRoot), roots, hash)
}

func (pipeline Pipeline) recordStaged(ctx base.StageContext) error {
	data, err := pipeline.nativeStagedManifest(ctx, true)
	if err != nil {
		return err
	}
	path, err := paths.StagedManifestPath(pipeline.ProjectRoot, pipeline.Mode.Name())
	if err != nil {
		return err
	}
	if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
		return err
	}
	return os.WriteFile(path, data, 0o644)
}

// StagedDrift compares the staged content with the manifest of the last sync
// and describes every file that was modified, added or removed since, by its
// path. recorded is false when no sync has left a manifest yet.
//
// With full set it hashes every staged file and also reports a harness root
// that is gone; that is the check behind `sync --verify-only`. Without it, it
// compares kind, size and modification time only and skips roots that no
// longer exist: enough for a sync to say what it is about to replace, since
// the rebuild that follows does not depend on the answer.
func (pipeline Pipeline) StagedDrift(full bool) (changes []string, recorded bool, err error) {
	path, err := paths.StagedManifestPath(pipeline.ProjectRoot, pipeline.Mode.Name())
	if err != nil {
		return nil, false, err
	}
	data, err := os.ReadFile(path)
	if os.IsNotExist(err) {
		return nil, false, nil
	}
	if err != nil {
		return nil, false, err
	}
	var expected stagedManifest
	if err := json.Unmarshal(data, &expected); err != nil {
		return nil, false, nil
	}
	ctx := pipeline.context()
	data, err = pipeline.nativeStagedManifest(ctx, full)
	if err != nil {
		return nil, true, err
	}
	var actual stagedManifest
	if err := json.Unmarshal(data, &actual); err != nil {
		return nil, true, err
	}
	for _, candidate := range pipeline.harnesses() {
		if _, recorded := expected[candidate.Target]; !recorded {
			continue
		}
		root, err := candidate.Root(ctx)
		if _, statErr := os.Stat(root); err != nil || statErr != nil {
			if full && len(expected[candidate.Target]) != 0 {
				changes = append(changes, fmt.Sprintf("missing   the staged %s root", candidate.Target))
			}
			continue
		}
		before, after := expected[candidate.Target], actual[candidate.Target]
		for relative, entry := range before {
			current, found := after[relative]
			file := filepath.Join(root, filepath.FromSlash(relative))
			switch {
			case !found:
				changes = append(changes, "missing   "+file)
			case current.Project && entry.Project:
			case current.Kind != entry.Kind || current.Size != entry.Size ||
				full && current.Digest != entry.Digest || !full && current.ModTime != entry.ModTime:
				changes = append(changes, "modified  "+file)
			}
		}
		for relative := range after {
			if _, found := before[relative]; !found {
				changes = append(changes, "added     "+filepath.Join(root, filepath.FromSlash(relative)))
			}
		}
	}
	sort.Strings(changes)
	return changes, true, nil
}
