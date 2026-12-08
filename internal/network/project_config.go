package network

import (
	"os"
	"path/filepath"
	"strings"

	gitconfig "github.com/go-git/go-git/v5/config"
	"github.com/olegpustovit/agentpack/internal/environment"
	"github.com/olegpustovit/agentpack/internal/paths"
)

// ProjectOriginFromConfig reads a checkout's origin without starting Git.
func ProjectOriginFromConfig(checkout string) string {
	key := NormalizeProjectOrigin(ProjectRemoteFromConfig(checkout))
	if strings.HasPrefix(key, "file://") {
		return ""
	}
	return CanonicalOrigin(key)
}

// ProjectRemoteFromConfig returns the configured origin URL, including local clone paths.
func ProjectRemoteFromConfig(checkout string) string {
	gitDir := filepath.Join(checkout, ".git")
	info, err := os.Stat(gitDir)
	if err != nil {
		return ""
	}
	if !info.IsDir() {
		data, err := paths.ReadRegularMetadata(gitDir)
		path, ok := strings.CutPrefix(strings.TrimSpace(string(data)), "gitdir: ")
		if err != nil || !ok {
			return ""
		}
		if !filepath.IsAbs(path) {
			path = filepath.Join(checkout, path)
		}
		gitDir = path
	}
	if data, err := paths.ReadRegularMetadata(filepath.Join(gitDir, "commondir")); err == nil {
		common := strings.TrimSpace(string(data))
		if !filepath.IsAbs(common) {
			common = filepath.Join(gitDir, common)
		}
		gitDir = common
	}
	data, err := paths.ReadRegularMetadata(filepath.Join(gitDir, "config"))
	if err != nil {
		return ""
	}
	cfg := gitconfig.NewConfig()
	if err := cfg.Unmarshal(data); err != nil {
		return ""
	}
	if origin := cfg.Remotes["origin"]; origin != nil && len(origin.URLs) > 0 {
		return origin.URLs[0]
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
		if found && BindingMatchesCheckout(binding, directory) {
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
				id, err := FolderIdentity(checkout)
				if err != nil {
					return "", "", err
				}
				binding := environment.Binding{Environment: filepath.Base(root), DefinitionRoot: root, WorkspaceRoot: checkout, FolderID: id}
				if err := environment.SaveBinding(binding); err != nil {
					return "", "", err
				}
				return "", root, nil
			}
		}
	}
	return "", "", nil
}

// BindingMatchesCheckout validates the identity attached to an automatic binding.
func BindingMatchesCheckout(binding environment.Binding, directory string) bool {
	if binding.FolderID == "" {
		return true
	}
	current, err := FolderIdentity(directory)
	return err == nil && SameFolder(binding.FolderID, current)
}
