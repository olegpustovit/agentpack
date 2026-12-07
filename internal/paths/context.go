package paths

import (
	"crypto/sha256"
	"fmt"
	"os"
	"path/filepath"
	"strings"
)

// Context separates where the portable definition lives from the checkout the
// agent uses as cwd.
type Context struct {
	// DefinitionRoot holds agentpack.toml and pack.lock.
	DefinitionRoot string
	// WorkspaceRoot is the checkout / agent cwd (.agents, overlays).
	WorkspaceRoot string
}

// ResolveContext builds a Context from explicit flags and an optional binding.
// Legacy --project-root alone keeps today's single-root behavior.
func ResolveContext(projectRoot, definitionRoot, workspaceRoot string, boundDefinition string) (Context, error) {
	workspace := firstNonEmpty(workspaceRoot, projectRoot)
	definition := firstNonEmpty(definitionRoot, boundDefinition, projectRoot)

	if workspace == "" {
		cwd, err := os.Getwd()
		if err != nil {
			return Context{}, fmt.Errorf("get current directory: %w", err)
		}
		workspace = cwd
	}
	ws, err := canonical(workspace)
	if err != nil {
		return Context{}, err
	}

	if definitionRoot == "" && boundDefinition != "" {
		if checkout, repo := CheckoutDefinition(ws); checkout != "" && repo != "" {
			return Context{DefinitionRoot: repo, WorkspaceRoot: ws}, nil
		}
	}
	if definition == "" {
		if _, root := CheckoutDefinition(ws); root != "" {
			return Context{DefinitionRoot: root, WorkspaceRoot: ws}, nil
		}
		return Context{}, fmt.Errorf("%w from %s", ErrProjectNotFound, ws)
	}
	def, err := canonical(definition)
	if err != nil {
		return Context{}, err
	}
	if !IsRegularFile(ManifestPath(def)) && !IsRegularFile(LockPath(def)) {
		return Context{}, fmt.Errorf("%w from %s", ErrProjectNotFound, def)
	}
	return Context{DefinitionRoot: def, WorkspaceRoot: ws}, nil
}

// ResolveContextOrCWD allows a missing definition (launchers / add), using cwd
// as both roots when nothing is discoverable.
func ResolveContextOrCWD(projectRoot, definitionRoot, workspaceRoot string, boundDefinition string) (Context, error) {
	ctx, err := ResolveContext(projectRoot, definitionRoot, workspaceRoot, boundDefinition)
	if err == nil {
		return ctx, nil
	}
	if definitionRoot != "" || boundDefinition != "" {
		return Context{}, err
	}
	workspace := firstNonEmpty(workspaceRoot, projectRoot)
	if workspace == "" {
		workspace, err = os.Getwd()
		if err != nil {
			return Context{}, err
		}
	}
	root, err := canonical(workspace)
	if err != nil {
		return Context{}, err
	}
	return Context{DefinitionRoot: root, WorkspaceRoot: root}, nil
}

func firstNonEmpty(values ...string) string {
	for _, value := range values {
		if value != "" {
			return value
		}
	}
	return ""
}

// CheckoutDefinition finds the nearest definition without walking past Git's checkout root.
func CheckoutDefinition(workspace string) (checkout, definition string) {
	for dir := workspace; ; dir = filepath.Dir(dir) {
		if definition == "" && (IsRegularFile(ManifestPath(dir)) || IsRegularFile(LockPath(dir))) {
			definition = dir
		}
		if _, err := os.Lstat(filepath.Join(dir, ".git")); err == nil {
			return dir, definition
		}
		if filepath.Dir(dir) == dir {
			return "", definition
		}
	}
}

// FoldedPackRoot is shared by gateway materialization and the launcher binding lookup.
func FoldedPackRoot(home, key string) string {
	slug := DashedLower(key)
	if len(slug) > 60 {
		slug = slug[:60]
	}
	digest := sha256.Sum256([]byte(key))
	return filepath.Join(home, "environments", fmt.Sprintf("pack-%s-%x", slug, digest[:8]))
}

// FoldedPathBase anchors project-local dependencies at the checkout.
func FoldedPathBase(definition, workspace string) string {
	if workspace != "" && strings.HasPrefix(filepath.Base(definition), "pack-") {
		if root, err := EnvironmentsRoot(); err == nil && filepath.Dir(definition) == root {
			if checkout, _ := CheckoutDefinition(workspace); checkout != "" {
				return checkout
			}
			return workspace
		}
	}
	return definition
}
