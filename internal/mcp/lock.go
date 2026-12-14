package mcp

const (
	Pinned     = "pinned"
	Unpinnable = "unpinnable"
	Unpinned   = "unpinned"
)

// LockedServer records what one merged MCP server definition runs. The
// definition digest covers the arguments and excludes environment values.
type LockedServer struct {
	Name          string `toml:"name"`
	Source        string `toml:"source"`
	Launcher      string `toml:"launcher"`
	Status        string `toml:"status"`
	Definition    string `toml:"definition"`
	Requested     string `toml:"requested,omitempty"`
	Package       string `toml:"package,omitempty"`
	Version       string `toml:"version,omitempty"`
	Integrity     string `toml:"integrity,omitempty"`
	Registry      string `toml:"registry,omitempty"`
	Host          string `toml:"host,omitempty"`
	Command       string `toml:"command,omitempty"`
	AllowUnpinned bool   `toml:"allow_unpinned,omitempty"`
	Reason        string `toml:"reason,omitempty"`
	// Bin is the package's executable that npx would run, relative to the
	// package directory. TreeDigest and Tree lock every package npm installs
	// for the server, so its dependencies cannot change between launches.
	Bin        string         `toml:"bin,omitempty"`
	TreeDigest string         `toml:"tree_digest,omitempty"`
	Tree       []NPMTreeEntry `toml:"tree,omitempty"`
}

// NPMTreeEntry is one installed package of a locked npm tree: where npm puts
// it (node_modules/...), the exact version and the registry tarball integrity.
// OS and CPU hold npm's platform constraints of optional packages.
type NPMTreeEntry struct {
	Path      string   `toml:"path"`
	Version   string   `toml:"version"`
	Integrity string   `toml:"integrity"`
	Resolved  string   `toml:"resolved,omitempty"`
	Optional  bool     `toml:"optional,omitempty"`
	OS        []string `toml:"os,omitempty"`
	CPU       []string `toml:"cpu,omitempty"`
}
