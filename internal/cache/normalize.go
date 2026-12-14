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

func NormalizePluginLayout(root string) error {
	if !HasPluginManifest(root) && !paths.IsRegularFile(filepath.Join(root, "SKILL.md")) && !paths.IsRegularFile(filepath.Join(root, paths.ManifestName)) {
		if _, err := materializeSinglePluginMarketplace(root); err != nil {
			return err
		}
	}
	cursorPath := CursorPluginManifestPath(root)
	manifests := []string{ClaudePluginManifestPath(root), cursorPath, CodexPluginManifestPath(root)}
	if !hasNormalizedPluginManifest(root) {
		if err := synthesizeManifestsFromAgentpack(root); err != nil {
			return err
		}
	}
	var source string
	for _, candidate := range manifests {
		if paths.IsRegularFile(candidate) {
			source = candidate
			break
		}
	}
	if source == "" {
		return nil
	}
	var plain, cursor []byte
	for _, target := range manifests {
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
		if target == cursorPath {
			data = cursor
		}
		if err := writeJSONBytes(target, data); err != nil {
			return err
		}
	}
	legacyMCP := filepath.Join(root, ".mcp.json")
	canonicalMCP := filepath.Join(root, "mcp.json")
	if paths.IsRegularFile(legacyMCP) && !paths.IsRegularFile(canonicalMCP) {
		if err := copyFile(legacyMCP, canonicalMCP); err != nil {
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
	stub := map[string]string{"name": name, "version": version, "description": description}
	plain, err := json.MarshalIndent(stub, "", "  ")
	if err != nil {
		return nil, nil, err
	}
	displayName, _ := source["displayName"].(string)
	if displayName == "" {
		displayName = name
	}
	stub["displayName"] = displayName
	cursor, err := json.MarshalIndent(stub, "", "  ")
	return plain, cursor, err
}

func synthesizeManifestsFromAgentpack(root string) error {
	projectManifest, err := manifest.Load(root)
	if err != nil || projectManifest == nil {
		return err
	}
	claude := map[string]any{"name": projectManifest.Name, "version": projectManifest.Version, "description": projectManifest.Description}
	if err := writeJSON(ClaudePluginManifestPath(root), claude); err != nil {
		return err
	}
	cursor := map[string]any{"name": projectManifest.Name, "displayName": projectManifest.Name, "version": projectManifest.Version, "description": projectManifest.Description}
	return writeJSON(CursorPluginManifestPath(root), cursor)
}

func writeJSON(path string, value any) error {
	data, err := json.MarshalIndent(value, "", "  ")
	if err != nil {
		return fmt.Errorf("encode JSON %s: %w", path, err)
	}
	return writeJSONBytes(path, data)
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
