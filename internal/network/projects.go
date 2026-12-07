package network

import (
	"context"
	"net/http"
	"net/url"
	"os"
	"os/exec"
	"path/filepath"
	"regexp"
	"strings"
	"sync"
	"time"

	"github.com/olegpustovit/agentpack/internal/github"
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

// ProjectOrigin is a checkout's RemoteOrigin under the name GitHub last reported for it.
func ProjectOrigin(ctx context.Context, git, directory string) string {
	return CanonicalOrigin(RemoteOrigin(ctx, git, directory))
}

// RemoteOrigin reads only Git metadata. It works for linked worktrees and honors Git URL rewrites.
func RemoteOrigin(ctx context.Context, git, directory string) string {
	raw := projectGitLine(ctx, git, directory, "remote", "get-url", "origin")
	origin := ResolveProjectOrigin(ctx, raw)
	if strings.HasPrefix(origin, "file://") {
		return ""
	}
	return origin
}

const (
	originNameTTL   = 24 * time.Hour
	originNameRetry = time.Hour
)

var githubOrigin = regexp.MustCompile(`^github\.com/([a-z0-9_.-]+)/([a-z0-9_.-]+)$`)

type originName struct {
	name    string
	checked time.Time
}

var (
	originNames    sync.Map // origin → originName; index.db is read once per process
	pendingOrigins sync.Map // GitHub origins whose current name is unknown or stale
)

// CanonicalOrigin follows a GitHub rename or transfer that GitHub reported earlier, so a repository
// cloned under an old name gets the same project key. It never contacts GitHub: an unknown or stale
// origin waits for ResolvePendingOrigins, which the gateway runs in the background.
func CanonicalOrigin(origin string) string {
	match := githubOrigin.FindStringSubmatch(origin)
	if match == nil {
		return origin
	}
	known, ok := originNames.Load(origin)
	if !ok {
		name, checked := github.CachedRepoName(match[1], match[2])
		known, _ = originNames.LoadOrStore(origin, originName{name, checked})
	}
	current := known.(originName)
	if time.Since(current.checked) > originNameTTL {
		pendingOrigins.Store(origin, struct{}{})
	}
	if current.name == "" {
		return origin
	}
	return "github.com/" + current.name
}

// ResolvePendingOrigins asks GitHub for the current name of each queued origin and reports whether any
// CanonicalOrigin answer changed. A failed lookup is retried an hour later.
func ResolvePendingOrigins(ctx context.Context, client *http.Client) bool {
	changed := false
	pendingOrigins.Range(func(key, _ any) bool {
		origin := key.(string)
		match := githubOrigin.FindStringSubmatch(origin)
		before := CanonicalOrigin(origin)
		name, err := github.RepoName(ctx, client, match[1], match[2])
		if ctx.Err() != nil {
			return false
		}
		pendingOrigins.Delete(origin)
		if err != nil {
			previous, _ := originNames.Load(origin)
			originNames.Store(origin, originName{previous.(originName).name, time.Now().Add(originNameRetry - originNameTTL)})
			return true
		}
		originNames.Store(origin, originName{name, time.Now()})
		changed = changed || "github.com/"+name != before
		return true
	})
	return changed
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
