package network

import (
	"context"
	"net/url"
	"os/exec"
	"path/filepath"
	"regexp"
	"strings"
	"time"
)

// ProjectContents is one folder's pack.lock as a node reports it.
type ProjectContents struct {
	Packages []ProjectPackage `json:"packages"`
	MCP      []ProjectMCP     `json:"mcp"`
	Modes    []ProjectMode    `json:"modes"`
}

// ProjectMode names one mode and what it turns off; selectors themselves stay on the node.
type ProjectMode struct {
	Name            string   `json:"name"`
	OffPackages     []string `json:"off_packages"`
	PartialPackages []string `json:"partial_packages"`
	OffMCP          []string `json:"off_mcp"`
}

type ProjectPackage struct {
	Module      string `json:"module"`
	Commit      string `json:"commit"`
	ContentHash string `json:"content_hash"`
	CacheKey    string `json:"cache_key"`
	Kind        string `json:"kind"`
	Name        string `json:"name"`
	URL         string `json:"url"`
	Direct      bool   `json:"direct"`
}

type ProjectMCP struct {
	Name      string `json:"name"`
	Source    string `json:"source"`
	Module    string `json:"module,omitempty"`
	Disabled  bool   `json:"disabled,omitempty"`
	Launcher  string `json:"launcher"`
	Status    string `json:"status"`
	Package   string `json:"package"`
	Version   string `json:"version"`
	Integrity string `json:"integrity"`
	Host      string `json:"host"`
	Reason    string `json:"reason"`
	// URL is set for a remote server that a shared MCP login can serve (mcp.LoginURL).
	URL string `json:"url,omitempty"`
	// Login is the credential ID this project picked for URL; empty means the first login.
	Login        string `json:"login,omitempty"`
	ProjectLogin bool   `json:"project_login,omitempty"` // the plugin's own project-scoped choice
	Transport    string `json:"transport,omitempty"`
}

var scpLike = regexp.MustCompile(`^(?:[^@/:]+@)?([^/:]+):(.+)$`)

// NormalizeProjectOrigin is a remote's address as one key: no credentials, scheme, port or ".git", lower case,
// so https, ssh and scp-style spellings of a remote match. A file:// URL or an absolute path keeps its
// path; a relative path names nothing another machine could clone, and gives "".
func NormalizeProjectOrigin(raw string) string {
	raw = strings.TrimSpace(raw)
	local := func(path string) string {
		return "file://" + filepath.ToSlash(strings.TrimSuffix(filepath.Clean(path), ".git"))
	}
	remote := func(host, path string) string {
		host = strings.ToLower(host)
		path = strings.Trim(path, "/")
		if host == "ssh.github.com" {
			host = "github.com"
		}
		if host == "github.com" {
			path = strings.ToLower(path)
		}
		if path == "" {
			return ""
		}
		return host + "/" + strings.ToLower(strings.TrimSuffix(path, ".git"))
	}
	u, err := url.Parse(raw)
	switch {
	case raw == "":
		return ""
	case err == nil && u.Scheme == "file":
		return local(u.Path)
	case err == nil && u.Host != "":
		return remote(u.Hostname(), u.Path)
	case filepath.IsAbs(raw):
		return local(raw)
	case strings.Contains(raw, "://"):
		return ""
	}
	match := scpLike.FindStringSubmatch(raw)
	if match == nil || len(match[1]) == 1 || strings.HasPrefix(match[2], ":") {
		return ""
	}
	return remote(match[1], match[2])
}

// ProjectOrigin reads only Git metadata. It works for linked worktrees and honors Git URL rewrites.
func ProjectOrigin(ctx context.Context, git, directory string) string {
	ctx, cancel := context.WithTimeout(ctx, 2*time.Second)
	defer cancel()
	raw, err := exec.CommandContext(ctx, git, "-C", directory, "remote", "get-url", "origin").Output()
	if err != nil {
		return ""
	}
	origin := NormalizeProjectOrigin(string(raw))
	if strings.HasPrefix(origin, "file://") {
		return ""
	}
	return origin
}
