package network

import (
	"context"
	"net/url"
	"os"
	"os/exec"
	"path/filepath"
	"regexp"
	"strings"
	"sync"
	"time"

	"github.com/olegpustovit/agentpack/internal/paths"
	"golang.org/x/sync/singleflight"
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
	raw := projectGitLine(ctx, git, directory, "remote", "get-url", "origin")
	origin := ResolveProjectOrigin(ctx, raw)
	if strings.HasPrefix(origin, "file://") {
		return ""
	}
	return origin
}

// ResolveProjectOrigin normalizes a Git remote after applying local OpenSSH host aliases.
func ResolveProjectOrigin(ctx context.Context, raw string) string {
	raw = strings.TrimSpace(raw)
	if u, err := url.Parse(raw); err == nil && u.Scheme == "ssh" && u.Hostname() != "" {
		host := u.Hostname()
		if resolved := resolveSSHHost(ctx, host); resolved != host {
			u.Host = resolved
			raw = u.String()
		}
	} else if !filepath.IsAbs(raw) && !strings.Contains(raw, "://") {
		if match := scpLike.FindStringSubmatchIndex(raw); match != nil && match[3]-match[2] > 1 && raw[match[4]] != ':' {
			host := raw[match[2]:match[3]]
			raw = raw[:match[2]] + resolveSSHHost(ctx, host) + raw[match[3]:]
		}
	}
	return NormalizeProjectOrigin(raw)
}

var sshHostCache sync.Map
var sshHostReads singleflight.Group
var sshHostName = regexp.MustCompile("^[A-Za-z0-9_][A-Za-z0-9_.-]*$")

func resolveSSHHost(ctx context.Context, host string) string {
	if !sshHostName.MatchString(host) {
		return host
	}
	if cached, ok := sshHostCache.Load(host); ok {
		return cached.(string)
	}
	read := sshHostReads.DoChan(host, func() (any, error) {
		if cached, ok := sshHostCache.Load(host); ok {
			return cached, nil
		}
		resolved := host
		if ssh, err := paths.LookPathForBackground("ssh"); err == nil {
			ctx, cancel := context.WithTimeout(context.WithoutCancel(ctx), 2*time.Second)
			defer cancel()
			command := exec.CommandContext(ctx, ssh, "-G", "--", host)
			command.WaitDelay = 100 * time.Millisecond
			if out, err := command.Output(); err == nil {
				for line := range strings.SplitSeq(string(out), "\n") {
					if value, ok := strings.CutPrefix(line, "hostname "); ok {
						if value = strings.TrimSpace(value); sshHostName.MatchString(value) {
							resolved = value
						}
						break
					}
				}
			}
		}
		sshHostCache.Store(host, resolved)
		return resolved, nil
	})
	select {
	case result := <-read:
		return result.Val.(string)
	case <-ctx.Done():
		return host
	}
}

// ProjectKey identifies a remote repository across machines and a local repository across worktrees.
func ProjectKey(ctx context.Context, git, node, directory string) string {
	return projectKey(ctx, git, node, directory, ProjectOrigin(ctx, git, directory))
}

func projectKey(ctx context.Context, git, node, directory, origin string) string {
	if origin != "" {
		return origin
	}
	if common := ProjectCommonDir(ctx, git, directory); common != "" {
		return "local:" + node + ":" + common
	}
	if info, err := os.Stat(filepath.Join(directory, paths.ManifestName)); err == nil && info.Mode().IsRegular() {
		if real, err := filepath.EvalSymlinks(directory); err == nil {
			return "dir:" + node + ":" + real
		}
	}
	return ""
}

func ProjectCommonDir(ctx context.Context, git, directory string) string {
	common := projectGitLine(ctx, git, directory, "rev-parse", "--path-format=absolute", "--git-common-dir")
	if filepath.IsAbs(common) {
		if real, err := filepath.EvalSymlinks(common); err == nil {
			return real
		}
	}
	return ""
}

func projectGitLine(ctx context.Context, git, directory string, args ...string) string {
	if git == "" {
		return ""
	}
	ctx, cancel := context.WithTimeout(ctx, 2*time.Second)
	defer cancel()
	raw, err := exec.CommandContext(ctx, git, append([]string{"-C", directory}, args...)...).Output()
	if err != nil {
		return ""
	}
	return strings.TrimSpace(string(raw))
}
