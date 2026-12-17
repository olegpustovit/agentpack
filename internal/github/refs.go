package github

import (
	"context"
	"encoding/base64"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"sort"
	"strings"
	"time"

	git "github.com/go-git/go-git/v5"
	"github.com/go-git/go-git/v5/config"
	"github.com/go-git/go-git/v5/storage/memory"
	"github.com/olegpustovit/agentpack/internal/native"
	"net/url"
	"regexp"
	"slices"
)

var (
	apiRoot       = "https://api.github.com"
	gitRemoteRoot = "https://github.com"
)

func gitRemoteURL(owner, repo string) string {
	return gitRemoteRoot + "/" + owner + "/" + repo + ".git"
}

func ResolveRef(ctx context.Context, client *http.Client, owner, repo, gitRef string, forceRefresh bool) (string, error) {
	if isFullCommit(gitRef) {
		return strings.ToLower(gitRef), nil
	}
	cached, hasCached, err := loadCachedRef(owner, repo, gitRef)
	if err != nil {
		return "", err
	}
	if !forceRefresh {
		if hasCached && isFresh(cached.CheckedAtUnix, refCacheTTL) {
			return cached.SHA, nil
		}
		if tags, found, err := loadCachedTags(owner, repo); err != nil {
			return "", err
		} else if found && isFresh(tags.CheckedAtUnix, tagCacheTTL) {
			for _, tag := range tags.Tags {
				if tag.Name == gitRef {
					return tag.SHA, nil
				}
			}
		}
	}
	var body struct {
		SHA string `json:"sha"`
	}
	restErr := githubJSON(ctx, client, fmt.Sprintf("/repos/%s/%s/commits/%s", owner, repo, gitRef), &body)
	sha := strings.ToLower(strings.TrimSpace(body.SHA))
	if restErr == nil && isFullCommit(sha) {
		if err := storeCachedRef(owner, repo, gitRef, sha); err != nil {
			return "", err
		}
		return sha, nil
	}
	if gitSHA, gitErr := resolveRefWithGit(ctx, owner, repo, gitRef); gitErr == nil {
		if err := storeCachedRef(owner, repo, gitRef, gitSHA); err != nil {
			return "", err
		}
		return gitSHA, nil
	}
	if hasCached {
		return cached.SHA, nil
	}
	if restErr != nil {
		return "", withAccessHint(restErr, owner, repo)
	}
	return "", fmt.Errorf("unexpected sha length: %s", sha)
}

func ListTags(ctx context.Context, client *http.Client, owner, repo string, forceRefresh bool) ([]Tag, error) {
	cached, found, err := loadCachedTags(owner, repo)
	if err != nil {
		return nil, err
	}
	if !forceRefresh && found && isFresh(cached.CheckedAtUnix, tagCacheTTL) {
		return append([]Tag(nil), cached.Tags...), nil
	}
	var response []struct {
		Name   string `json:"name"`
		Commit struct {
			SHA string `json:"sha"`
		} `json:"commit"`
	}
	restErr := githubJSON(ctx, client, fmt.Sprintf("/repos/%s/%s/tags?per_page=100", owner, repo), &response)
	if restErr == nil {
		tags := make([]Tag, 0, len(response))
		for _, tag := range response {
			tags = append(tags, Tag{Name: tag.Name, SHA: strings.ToLower(tag.Commit.SHA)})
		}
		sort.Slice(tags, func(i, j int) bool { return tags[i].Name < tags[j].Name })
		if err := storeCachedTags(owner, repo, tags); err != nil {
			return nil, err
		}
		return tags, nil
	}
	if tags, gitErr := listTagsWithGit(ctx, owner, repo); gitErr == nil {
		if err := storeCachedTags(owner, repo, tags); err != nil {
			return nil, err
		}
		return tags, nil
	}
	if found {
		return append([]Tag(nil), cached.Tags...), nil
	}
	return nil, withAccessHint(restErr, owner, repo)
}

func githubJSON(ctx context.Context, client *http.Client, endpoint string, destination any) error {
	if client == nil {
		client = &http.Client{Timeout: 120 * time.Second}
	}
	request, err := http.NewRequestWithContext(ctx, http.MethodGet, apiRoot+endpoint, nil)
	if err != nil {
		return err
	}
	request.Header.Set("Accept", "application/vnd.github+json")
	if token := githubToken(); token != "" {
		request.Header.Set("Authorization", "Bearer "+token)
	}
	response, err := client.Do(request)
	if err != nil {
		return fmt.Errorf("GitHub API: %w", err)
	}
	defer response.Body.Close()
	if response.StatusCode < 200 || response.StatusCode >= 300 {
		body, _ := io.ReadAll(io.LimitReader(response.Body, 500))
		return &apiStatusError{status: response.StatusCode, message: fmt.Sprintf("GitHub API: GET %s -> %s: %s", request.URL, response.Status, body)}
	}
	if err := json.NewDecoder(response.Body).Decode(destination); err != nil {
		return fmt.Errorf("GitHub API JSON: %w", err)
	}
	return nil
}

// RepoFile reads one file from a repository's default branch, cached in index.db for ttl.
// A failed refresh falls back to the cached copy. shortcut: the contents API inlines files
// up to 1 MB only; switch to the raw media type if a catalog file outgrows that.
func RepoFile(ctx context.Context, client *http.Client, owner, repo, path string, ttl time.Duration) ([]byte, error) {
	key := fileCacheKey(owner, repo, path)
	var cached cachedFile
	found, err := readMetadata(fileCacheBucket, key, &cached)
	if err != nil {
		return nil, err
	}
	if found && isFresh(cached.CheckedAtUnix, ttl) {
		return cached.Content, nil
	}
	var body struct {
		Content  string `json:"content"`
		Encoding string `json:"encoding"`
	}
	restErr := githubJSON(ctx, client, fmt.Sprintf("/repos/%s/%s/contents/%s", owner, repo, strings.Trim(path, "/")), &body)
	if restErr == nil && body.Encoding != "base64" {
		restErr = fmt.Errorf("GitHub API: %s/%s/%s is not inlined (encoding %q)", owner, repo, path, body.Encoding)
	}
	var content []byte
	if restErr == nil {
		content, restErr = base64.StdEncoding.DecodeString(strings.ReplaceAll(body.Content, "\n", ""))
	}
	if restErr != nil {
		if found {
			return cached.Content, nil
		}
		return nil, withAccessHint(restErr, owner, repo)
	}
	if err := writeMetadata(fileCacheBucket, key, cachedFile{Content: content, CheckedAtUnix: time.Now().Unix()}); err != nil {
		return nil, err
	}
	return content, nil
}

var repoNameBucket = []byte("github_repo_name")

type cachedRepoName struct {
	Name          string `json:"name"`
	CheckedAtUnix int64  `json:"checked_at_unix"`
}

// CachedRepoName is the owner/name GitHub last reported for owner/repo and when, without contacting GitHub.
func CachedRepoName(owner, repo string) (string, time.Time) {
	var cached cachedRepoName
	if found, err := readMetadata(repoNameBucket, repoCacheKey(owner, repo), &cached); err != nil || !found {
		return "", time.Time{}
	}
	return cached.Name, time.Unix(cached.CheckedAtUnix, 0)
}

// RepoName asks GitHub for a repository's current lower-case owner/name, which follows renames and
// transfers, and caches the answer for CachedRepoName.
func RepoName(ctx context.Context, client *http.Client, owner, repo string) (string, error) {
	var body struct {
		FullName string `json:"full_name"`
	}
	if err := githubJSON(ctx, client, "/repos/"+owner+"/"+repo, &body); err != nil {
		return "", withAccessHint(err, owner, repo)
	}
	name := strings.ToLower(body.FullName)
	if before, after, ok := strings.Cut(name, "/"); !ok || before == "" || after == "" || strings.Contains(after, "/") {
		return "", fmt.Errorf("GitHub API: unexpected repository name %q", body.FullName)
	}
	return name, writeMetadata(repoNameBucket, repoCacheKey(owner, repo), cachedRepoName{Name: name, CheckedAtUnix: time.Now().Unix()})
}

func resolveRefWithGit(ctx context.Context, owner, repo, gitRef string) (string, error) {
	output, err := gitLSRemote(ctx, owner, repo, gitRef)
	if err != nil {
		return "", err
	}
	return resolveSHAFromLSRemote(output, gitRef)
}

func listTagsWithGit(ctx context.Context, owner, repo string) ([]Tag, error) {
	output, err := gitLSRemote(ctx, owner, repo, "refs/tags/*")
	if err != nil {
		return nil, err
	}
	return tagPairsFromLSRemote(output), nil
}

func gitLSRemote(ctx context.Context, owner, repo, _ string) (string, error) {
	remote := git.NewRemote(memory.NewStorage(), &config.RemoteConfig{
		Name: "origin",
		URLs: []string{gitRemoteURL(owner, repo)},
	})
	references, err := remote.ListContext(ctx, &git.ListOptions{PeelingOption: git.AppendPeeled})
	if err != nil {
		if token := githubToken(); token != "" {
			references, err = remote.ListContext(ctx, &git.ListOptions{PeelingOption: git.AppendPeeled, Auth: gitAuth(token)})
		}
	}
	if err != nil {
		return "", fmt.Errorf("git protocol ls-refs: %w", err)
	}
	hashes := make(map[string]string, len(references))
	for _, reference := range references {
		if !reference.Hash().IsZero() {
			hashes[reference.Name().String()] = reference.Hash().String()
		}
	}
	var output strings.Builder
	for _, reference := range references {
		hash := reference.Hash().String()
		if reference.Hash().IsZero() {
			hash = hashes[reference.Target().String()]
		}
		if hash == "" {
			continue
		}
		fmt.Fprintf(&output, "%s\t%s\n", hash, reference.Name())
	}
	return output.String(), nil
}

func resolveSHAFromLSRemote(output, gitRef string) (string, error) {
	if sha, handled := native.GitRemoteRef(output, gitRef); handled {
		if sha != "" {
			return sha, nil
		}
		return "", fmt.Errorf("git protocol fallback could not resolve ref %s", gitRef)
	}
	refs := parseLSRemote(output)
	wanted := []string{gitRef, "refs/heads/" + gitRef, "refs/tags/" + gitRef + "^{}", "refs/tags/" + gitRef}
	if gitRef == "HEAD" {
		wanted = []string{"HEAD"}
	}
	for _, name := range wanted {
		if sha := refs[name]; isFullCommit(sha) {
			return strings.ToLower(sha), nil
		}
	}
	return "", fmt.Errorf("git protocol fallback could not resolve ref %s", gitRef)
}

func tagPairsFromLSRemote(output string) []Tag {
	if fields, handled := native.GitRemoteTags(output); handled {
		tags := make([]Tag, 0, len(fields)/2)
		for i := 0; i < len(fields); i += 2 {
			tags = append(tags, Tag{Name: fields[i], SHA: fields[i+1]})
		}
		return tags
	}
	refs := parseLSRemote(output)
	byName := make(map[string]string)
	for ref, sha := range refs {
		if !strings.HasPrefix(ref, "refs/tags/") {
			continue
		}
		name := strings.TrimPrefix(ref, "refs/tags/")
		peeled := strings.TrimSuffix(name, "^{}")
		if strings.HasSuffix(name, "^{}") || byName[peeled] == "" {
			byName[peeled] = strings.ToLower(sha)
		}
	}
	tags := make([]Tag, 0, len(byName))
	for name, sha := range byName {
		tags = append(tags, Tag{Name: name, SHA: sha})
	}
	sort.Slice(tags, func(i, j int) bool { return tags[i].Name < tags[j].Name })
	return tags
}

func parseLSRemote(output string) map[string]string {
	refs := make(map[string]string)
	for _, line := range strings.Split(output, "\n") {
		fields := strings.Fields(line)
		if len(fields) == 2 {
			refs[fields[1]] = fields[0]
		}
	}
	return refs
}

func isFullCommit(value string) bool {
	if len(value) != 40 {
		return false
	}
	for _, character := range value {
		if !strings.ContainsRune("0123456789abcdefABCDEF", character) {
			return false
		}
	}
	return true
}

var repoPart = regexp.MustCompile(`^[A-Za-z0-9_.-]+$`)

// Latest is the newest version of a package. Current lists the given pins that already hold it: a pin
// newer than the last commit touching the package's folder has the same files, so it is not behind.
type Latest struct {
	Commit      string   `json:"commit"`
	CommittedAt string   `json:"committed_at,omitempty"`
	Current     []string `json:"current"`
	// False when GitHub's API was unavailable: Commit is the repository's HEAD, which may not touch this folder.
	Exact bool `json:"exact"`
}

// LatestVersion asks GitHub for the last commit that changed a package. With the API rate limited or
// unreachable it falls back to the repository's HEAD over the Git protocol.
func LatestVersion(ctx context.Context, client *http.Client, owner, repo, path string, pins []string) (Latest, error) {
	if !repoPart.MatchString(owner) || !repoPart.MatchString(repo) {
		return Latest{}, fmt.Errorf("only GitHub packages have a latest version")
	}
	var commits []struct {
		SHA    string `json:"sha"`
		Commit struct {
			Committer struct {
				Date string `json:"date"`
			} `json:"committer"`
		} `json:"commit"`
	}
	endpoint := fmt.Sprintf("/repos/%s/%s/commits?per_page=1", owner, repo)
	if path != "" {
		endpoint += "&path=" + url.QueryEscape(path)
	}
	if err := githubJSON(ctx, client, endpoint, &commits); err != nil || len(commits) == 0 {
		sha, gitErr := resolveRefWithGit(ctx, owner, repo, "HEAD")
		if gitErr != nil {
			return Latest{}, withAccessHint(fmt.Errorf("could not look up the latest version of %s/%s", owner, repo), owner, repo)
		}
		current := []string{}
		if slices.Contains(pins, sha) {
			current = append(current, sha)
		}
		return Latest{Commit: sha, Current: current}, nil
	}
	latest := Latest{Commit: commits[0].SHA, CommittedAt: commits[0].Commit.Committer.Date, Current: []string{}, Exact: true}
	for _, pin := range slices.Compact(slices.Sorted(slices.Values(pins))) {
		if !isFullCommit(pin) {
			continue
		}
		if pin == latest.Commit {
			latest.Current = append(latest.Current, pin)
			continue
		}
		if path == "" {
			continue
		}
		var comparison struct {
			Status string `json:"status"`
		}
		if githubJSON(ctx, client, fmt.Sprintf("/repos/%s/%s/compare/%s...%s", owner, repo, latest.Commit, pin), &comparison) == nil && (comparison.Status == "ahead" || comparison.Status == "identical") {
			latest.Current = append(latest.Current, pin)
		}
	}
	return latest, nil
}
