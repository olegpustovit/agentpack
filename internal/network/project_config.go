package network

import (
	"context"
	gitconfig "github.com/go-git/go-git/v5/config"
	"github.com/olegpustovit/agentpack/internal/environment"
	"github.com/olegpustovit/agentpack/internal/paths"
	"os"
	"path/filepath"
	"strings"
)

// ProjectOriginFromConfig reads a checkout's origin without starting Git.
func ProjectOriginFromConfig(checkout string) string {
	gitDir := filepath.Join(checkout, ".git")
	info, err := os.Stat(gitDir)
	if err != nil {
		return ""
	}
	if !info.IsDir() {
		data, err := os.ReadFile(gitDir)
		path, ok := strings.CutPrefix(strings.TrimSpace(string(data)), "gitdir: ")
		if err != nil || !ok {
			return ""
		}
		if !filepath.IsAbs(path) {
			path = filepath.Join(checkout, path)
		}
		gitDir = path
	}
	if data, err := os.ReadFile(filepath.Join(gitDir, "commondir")); err == nil {
		common := strings.TrimSpace(string(data))
		if !filepath.IsAbs(common) {
			common = filepath.Join(gitDir, common)
		}
		gitDir = common
	}
	data, err := os.ReadFile(filepath.Join(gitDir, "config"))
	if err != nil {
		return ""
	}
	cfg := gitconfig.NewConfig()
	if err := cfg.Unmarshal(data); err != nil {
		return ""
	}
	if origin := cfg.Remotes["origin"]; origin != nil && len(origin.URLs) > 0 {
		key := ResolveProjectOrigin(context.Background(), origin.URLs[0])
		if !strings.HasPrefix(key, "file://") {
			return key
		}
	}
	return ""
}

// ProjectDefinition discovers a checkout definition or its external binding.
func ProjectDefinition(home, workspace string, autoBind bool) (definition, bound string, err error) {
	abs, err := filepath.Abs(workspace)
	if err != nil {
		return "", "", err
	}
	if real, err := filepath.EvalSymlinks(abs); err == nil {
		abs = real
	}
	checkout, repo := paths.CheckoutDefinition(abs)
	if checkout != "" && repo != "" {
		return repo, "", nil
	}
	for _, directory := range []string{abs, checkout} {
		if directory == "" {
			break
		}
		binding, found, err := environment.LoadBinding(directory)
		if err != nil {
			return "", "", err
		}
		if found {
			return "", binding.DefinitionRoot, nil
		}
		if abs == checkout {
			break
		}
	}
	if autoBind && checkout != "" && home != "" {
		if key := ProjectOriginFromConfig(checkout); key != "" {
			root := paths.FoldedPackRoot(home, key)
			if paths.IsRegularFile(paths.ManifestPath(root)) {
				binding := environment.Binding{Environment: filepath.Base(root), DefinitionRoot: root, WorkspaceRoot: checkout}
				if err := environment.SaveBinding(binding); err != nil {
					return "", "", err
				}
				return "", root, nil
			}
		}
	}
	return "", "", nil
}
