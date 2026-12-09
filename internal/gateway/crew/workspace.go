package crew

import (
	"errors"
	"os"
	"path/filepath"
	"strings"

	"github.com/olegpustovit/agentpack/internal/paths"
	"github.com/olegpustovit/agentpack/internal/state"
)

func Workspace(home, agentID string) string {
	return filepath.Join(home, "crew", "agents", agentID)
}

func EnsureWorkspace(home, agentID string) (string, error) {
	if !filepath.IsAbs(home) || !filepath.IsLocal(agentID) || agentID == "." || strings.ContainsAny(agentID, "/\\") {
		return "", state.ErrCrewInvalid
	}
	dir := Workspace(home, agentID)
	for _, path := range []string{filepath.Dir(filepath.Dir(dir)), filepath.Dir(dir), dir} {
		if err := paths.EnsureOwnedPrivateDirectory(path); err != nil {
			return "", err
		}
	}
	manifest := filepath.Join(dir, "agentpack.toml")
	f, err := os.OpenFile(manifest, os.O_WRONLY|os.O_CREATE|os.O_EXCL, 0600)
	if errors.Is(err, os.ErrExist) {
		info, err := os.Lstat(manifest)
		if err != nil {
			return "", err
		}
		if !info.Mode().IsRegular() {
			return "", state.ErrCrewInvalid
		}
		return dir, nil
	}
	if err != nil {
		return "", err
	}
	return dir, f.Close()
}
