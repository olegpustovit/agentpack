package paths

import "os"

// ClearGitLocalEnv removes Git's per-repository overrides before tests open
// their own checkouts. Keep the list in sync with git rev-parse --local-env-vars.
func ClearGitLocalEnv() {
	for _, key := range [...]string{
		"GIT_ALTERNATE_OBJECT_DIRECTORIES", "GIT_COMMON_DIR", "GIT_CONFIG",
		"GIT_CONFIG_COUNT", "GIT_CONFIG_PARAMETERS", "GIT_DIR", "GIT_GRAFT_FILE",
		"GIT_IMPLICIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_NO_REPLACE_OBJECTS",
		"GIT_OBJECT_DIRECTORY", "GIT_PREFIX", "GIT_REPLACE_REF_BASE",
		"GIT_SHALLOW_FILE", "GIT_WORK_TREE",
	} {
		_ = os.Unsetenv(key)
	}
}
