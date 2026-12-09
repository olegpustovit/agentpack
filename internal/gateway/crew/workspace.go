package crew

import "path/filepath"

// Workspace is the persistent folder of one agent on the machine that runs its turns.
func Workspace(home, agentID string) string { return filepath.Join(home, "crew", "agents", agentID) }
