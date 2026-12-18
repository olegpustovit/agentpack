package cache

import (
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"

	"github.com/olegpustovit/agentpack/internal/manifest"
	"github.com/olegpustovit/agentpack/internal/native"
	"github.com/olegpustovit/agentpack/internal/paths"
)

func prepareFetchedTree(root, expected string) (native.PreparedCacheTree, bool, error) {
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
	if handled, err := native.NormalizeCacheTree(root, loadProjectMetadata(root), resolveMarketplace(root)); handled || err != nil {
		return err
	}
	return normalizePluginLayoutGo(root)
}

func normalizePluginLayoutGo(root string) error {
	if !HasPluginManifest(root) && !paths.IsRegularFile(filepath.Join(root, "SKILL.md")) && !paths.IsRegularFile(filepath.Join(root, paths.ManifestName)) {
		if _, err := materializeSinglePluginMarketplace(root); err != nil {
			return err
		}
	}
	cursorPath := CursorPluginManifestPath(root)
	manifests := [3]string{ClaudePluginManifestPath(root), cursorPath, CodexPluginManifestPath(root)}
	var source string
	for _, candidate := range manifests {
		if paths.IsRegularFile(candidate) {
			source = candidate
			break
		}
	}
	if source == "" {
		materialized, err := synthesizeManifestsFromAgentpack(root, manifests)
		if err != nil || !materialized {
			return err
		}
	} else if err := completeVendorManifests(source, manifests); err != nil {
		return err
	}
	legacyMCP := filepath.Join(root, ".mcp.json")
	canonicalMCP := filepath.Join(root, "mcp.json")
	if paths.IsRegularFile(legacyMCP) && !paths.IsRegularFile(canonicalMCP) {
		return copyFile(legacyMCP, canonicalMCP)
	}
	return nil
}

func completeVendorManifests(source string, manifests [3]string) error {
	var plain, cursor []byte
	for index, target := range manifests {
		if paths.IsRegularFile(target) {
			continue
		}
		if plain == nil {
			var err error
			plain, cursor, err = pluginManifestStubs(source)
			if err != nil {
				return err
			}
		}
		data := plain
		if index == 1 {
			data = cursor
		}
		if err := writeJSONBytes(target, data); err != nil {
			return err
		}
	}
	return nil
}

func pluginManifestStubs(sourceManifest string) ([]byte, []byte, error) {
	data, err := os.ReadFile(sourceManifest)
	if err != nil {
		return nil, nil, fmt.Errorf("read JSON %s: %w", sourceManifest, err)
	}
	if plain, cursor, ok := native.ManifestStubs(data); ok {
		return plain, cursor, nil
	}
	var source map[string]any
	if err := json.Unmarshal(data, &source); err != nil {
		return nil, nil, fmt.Errorf("parse JSON %s: %w", sourceManifest, err)
	}
	name, _ := source["name"].(string)
	if name == "" {
		name = "plugin"
	}
	version, _ := source["version"].(string)
	if version == "" {
		version = "1.0.0"
	}
	description, _ := source["description"].(string)
	if description == "" {
		description, _ = source["displayName"].(string)
	}
	displayName, _ := source["displayName"].(string)
	if displayName == "" {
		displayName = name
	}
	return encodeManifestStubs(name, version, description, displayName)
}

func synthesizeManifestsFromAgentpack(root string, manifests [3]string) (bool, error) {
	projectManifest, err := manifest.Load(root)
	if err != nil || projectManifest == nil {
		return false, err
	}
	name, version, description := projectManifest.Name, projectManifest.Version, projectManifest.Description
	plain, cursor, projected := native.ProjectManifestStubs(name, version, description)
	if !projected {
		plain, cursor, err = encodeManifestStubs(name, version, description, name)
		if err != nil {
			return false, err
		}
	}
	for index, data := range [3][]byte{plain, cursor, plain} {
		if index == 2 && !projected {
			// The legacy two-pass writer redecodes Claude's JSON for Codex.
			return true, completeVendorManifests(manifests[0], manifests)
		}
		if err := writeJSONBytes(manifests[index], data); err != nil {
			return false, err
		}
	}
	return true, nil
}

func encodeManifestStubs(name, version, description, displayName string) ([]byte, []byte, error) {
	stub := map[string]string{"name": name, "version": version, "description": description}
	plain, err := json.MarshalIndent(stub, "", "  ")
	if err != nil {
		return nil, nil, err
	}
	stub["displayName"] = displayName
	cursor, err := json.MarshalIndent(stub, "", "  ")
	return plain, cursor, err
}

func writeJSONBytes(path string, data []byte) error {
	if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
		return fmt.Errorf("create JSON parent %s: %w", filepath.Dir(path), err)
	}
	if err := os.WriteFile(path, data, 0o644); err != nil {
		return fmt.Errorf("write JSON %s: %w", path, err)
	}
	return nil
}
