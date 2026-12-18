package cache

import (
	"fmt"

	"github.com/olegpustovit/agentpack/internal/manifest"
	"github.com/olegpustovit/agentpack/internal/native"
	"github.com/olegpustovit/agentpack/internal/paths"
)

func prepareFetchedTree(root, expected string) (native.PreparedCacheTree, error) {
	return native.PrepareCacheTree(root, expected, loadProjectMetadata(root), resolveMarketplace(root))
}

func resolveMarketplace(root string) func() error {
	return func() error {
		materialized, err := materializeSinglePluginMarketplace(root)
		if err == nil && !materialized {
			return fmt.Errorf("marketplace manifest missing from %s", root)
		}
		return err
	}
}

func loadProjectMetadata(root string) func() (string, string, string, error) {
	return func() (string, string, string, error) {
		project, err := manifest.Load(root)
		if err != nil {
			return "", "", "", err
		}
		if project == nil {
			return "", "", "", fmt.Errorf("manifest missing: %s", paths.ManifestPath(root))
		}
		return project.Name, project.Version, project.Description, nil
	}
}

func NormalizePluginLayout(root string) error {
	return native.NormalizeCacheTree(root, loadProjectMetadata(root), resolveMarketplace(root))
}
