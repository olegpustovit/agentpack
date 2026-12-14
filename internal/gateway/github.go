package gateway

import (
	"cmp"
	"context"
	"crypto/sha256"
	"database/sql"
	"encoding/base64"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"regexp"
	"slices"
	"strconv"
	"strings"
	"sync"
	"time"

	"github.com/olegpustovit/agentpack/internal/gateway/projectartifacts"
	"github.com/olegpustovit/agentpack/internal/native"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state"
)

const (
	defaultGitHubAPIBase = "https://api.github.com"
	gitHubOwnersTTL      = 10 * time.Minute
	gitHubReposTTL       = time.Minute
	gitHubMaxCacheSize   = 256
	gitHubMaxBodyBytes   = 4 << 20
	gitHubMaxPages       = 5
	gitHubSearchPageSize = 50
)

var (
	gitHubOwnerPattern       = regexp.MustCompile(`^[A-Za-z0-9][A-Za-z0-9_-]{0,38}$`)
	gitHubHTTPClient         = &http.Client{Timeout: 15 * time.Second}
	errGitHubInput           = errors.New("invalid GitHub request")
	errGitHubForbidden       = errors.New("an enabled account is required for GitHub access")
	errGitHubIdentityMissing = errors.New("git identity unavailable")
)

type gitHubInputError string

func (e gitHubInputError) Error() string { return string(e) }
func (e gitHubInputError) Unwrap() error { return errGitHubInput }

type gitHubCheckoutError struct{ error }

type gitHubAPIError struct {
	status    int
	operation string
	message   string
}

func (e *gitHubAPIError) Error() string {
	if e.message != "" {
		return fmt.Sprintf("GitHub could not %s (%d: %s)", e.operation, e.status, e.message)
	}
	return fmt.Sprintf("GitHub could not %s (%d)", e.operation, e.status)
}

type gitHubAccountInfo struct {
	ID     string   `json:"id"`
	Login  string   `json:"login"`
	Name   string   `json:"name"`
	Owners []string `json:"owners"`
}

type gitHubRepoInfo struct {
	Owner         string `json:"owner"`
	Name          string `json:"name"`
	Private       bool   `json:"private"`
	DefaultBranch string `json:"default_branch"`
	CloneURL      string `json:"clone_url"`
	PushedAt      string `json:"pushed_at"`
}

type gitHubReposResponse struct {
	Repos []gitHubRepoInfo `json:"repos"`
	Next  string           `json:"next"`
}

type gitHubBranchesResponse struct {
	Branches      []string `json:"branches"`
	DefaultBranch string   `json:"default_branch"`
}

type gitHubCheckoutResponse struct {
	Path  string `json:"path"`
	Reuse bool   `json:"reuse"`
}

type gitHubSessionStart struct {
	Account string `json:"account"`
	Owner   string `json:"owner"`
	Name    string `json:"name"`
	Branch  string `json:"branch,omitempty"`
}

type gitHubCache struct {
	mu     sync.Mutex
	owners map[gitHubOwnerKey]gitHubCachedOwners
	repos  map[gitHubRepoKey]gitHubCachedRepos
}

type gitHubOwnerKey struct {
	identity  string
	tokenHash [sha256.Size]byte
}

type gitHubCachedOwners struct {
	login   string
	owners  []string
	expires time.Time
}

type gitHubRepoKey struct {
	identity  string
	tokenHash [sha256.Size]byte
	q, cursor string
}

type gitHubCachedRepos struct {
	value   gitHubReposResponse
	expires time.Time
}

func (g *Gateway) registerGitHub(mux routeRegistrar) {
	mux.HandleFunc("GET /api/github/accounts", g.serveGitHubAccounts)
	mux.HandleFunc("GET /api/github/repos", g.serveGitHubRepos)
	mux.HandleFunc("GET /api/github/branches", g.serveGitHubBranches)
	mux.HandleFunc("GET /api/github/checkout", g.serveGitHubCheckout)
}

func validGitHubOwner(owner string) bool {
	return gitHubOwnerPattern.MatchString(owner)
}

func validGitHubRepoName(name string) bool {
	return len(name) >= 1 && len(name) <= 100 && name != "." && name != ".." &&
		!strings.HasPrefix(name, "-") && gitRemotePart.MatchString(name)
}

func validGitBranch(branch string) bool {
	if len(branch) == 0 || len(branch) > 255 || branch == "@" ||
		strings.HasPrefix(branch, "-") || strings.HasPrefix(branch, "/") || strings.HasSuffix(branch, "/") ||
		strings.HasPrefix(branch, ".") || strings.HasSuffix(branch, ".") || strings.HasSuffix(branch, ".lock") ||
		strings.Contains(branch, "..") || strings.Contains(branch, "//") || strings.Contains(branch, "@{") ||
		strings.Contains(branch, "/.") {
		return false
	}
	for i := range len(branch) {
		c := branch[i]
		if c < 0x20 || c == 0x7f || strings.IndexByte(" ~^:?*[\\", c) >= 0 {
			return false
		}
	}
	return true
}

func validGitHubToken(token string) bool {
	return native.NewGitHubToken(token).Valid()
}

func (g *Gateway) gitHubBaseURL() string {
	return strings.TrimRight(cmp.Or(g.gitHubAPIBase, defaultGitHubAPIBase), "/")
}

func (g *Gateway) cloneURLForGitHub(owner, name string) string {
	if g.gitHubCloneURL != nil {
		return g.gitHubCloneURL(owner, name)
	}
	return fmt.Sprintf("https://github.com/%s/%s.git", owner, name)
}

func (g *Gateway) gitHubCallerAccount(w http.ResponseWriter, r *http.Request) (string, bool) {
	_, account, ok := credentialAccount(r)
	if !ok || callerOf(r.Context()) == callerMCP {
		http.Error(w, errGitHubForbidden.Error(), http.StatusForbidden)
		return "", false
	}
	return account, true
}

func (g *Gateway) gitHubIdentityFor(ctx context.Context, account, id string) (state.GitIdentity, error) {
	if id == "" {
		return state.GitIdentity{}, gitHubInputError("account is required")
	}
	identity, err := g.gitCredentials().GitIdentity(ctx, account, id)
	if errors.Is(err, sql.ErrNoRows) {
		return state.GitIdentity{}, errGitHubIdentityMissing
	}
	if err != nil {
		return state.GitIdentity{}, err
	}
	if !validGitHubToken(identity.Secret.GHToken) {
		return state.GitIdentity{}, gitHubInputError("git identity has no GitHub token")
	}
	return identity, nil
}

func writeGitHubError(w http.ResponseWriter, r *http.Request, err error) {
	var apiErr *gitHubAPIError
	switch {
	case errors.Is(err, errGitHubInput):
		badRequest(w, err.Error())
	case errors.Is(err, errGitHubForbidden):
		http.Error(w, err.Error(), http.StatusForbidden)
	case errors.Is(err, errGitHubIdentityMissing):
		http.Error(w, err.Error(), http.StatusNotFound)
	case errors.As(err, &apiErr):
		if event := obs.From(r.Context()); event != nil {
			event.Fail(err)
		}
		if apiErr.status == http.StatusNotFound {
			http.Error(w, fmt.Sprint(obs.Redact(apiErr.Error())), http.StatusNotFound)
			return
		}
		http.Error(w, fmt.Sprint(obs.Redact(apiErr.Error())), http.StatusBadGateway)
	default:
		fail(w, r, err)
	}
}

func redactToken(value, token string) string {
	return fmt.Sprint(obs.Redact(native.NewGitHubToken(token).Redact(value)))
}

func (g *Gateway) gitHubGet(ctx context.Context, token, path, operation string, out any) (http.Header, error) {
	return g.gitHubGetAuthorized(ctx, native.NewGitHubToken(token), path, operation, out)
}

func (g *Gateway) gitHubGetAuthorized(ctx context.Context, token native.GitHubToken, path, operation string, out any) (http.Header, error) {
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, g.gitHubBaseURL()+path, nil)
	if err != nil {
		return nil, fmt.Errorf("GitHub could not %s: %w", operation, err)
	}
	req.Header.Set("Accept", "application/vnd.github+json")
	req.Header.Set("X-GitHub-Api-Version", "2022-11-28")
	req.Header.Set("User-Agent", "agentpack")

	resp, err := token.Do(gitHubHTTPClient, req)
	if err != nil {
		var urlErr *url.Error
		if errors.As(err, &urlErr) {
			err = urlErr.Err
		}
		return nil, fmt.Errorf("GitHub could not %s: %s", operation, fmt.Sprint(obs.Redact(token.Redact(err.Error()))))
	}
	defer resp.Body.Close()

	body, err := io.ReadAll(io.LimitReader(resp.Body, gitHubMaxBodyBytes))
	if err != nil {
		return nil, fmt.Errorf("GitHub could not %s: %s", operation, fmt.Sprint(obs.Redact(token.Redact(err.Error()))))
	}
	if resp.StatusCode >= http.StatusBadRequest {
		var payload struct {
			Message string `json:"message"`
		}
		_ = json.Unmarshal(body, &payload)
		msg := strings.TrimSpace(payload.Message)
		if len(msg) > 200 {
			msg = msg[:200]
		}
		return nil, &gitHubAPIError{status: resp.StatusCode, operation: operation, message: fmt.Sprint(obs.Redact(token.Redact(msg)))}
	}
	if err := json.Unmarshal(body, out); err != nil {
		return nil, fmt.Errorf("GitHub returned invalid data when attempting to %s", operation)
	}
	return resp.Header, nil
}

func gitHubHasNextPage(linkHeader string) bool {
	for part := range strings.SplitSeq(linkHeader, ",") {
		_, params, ok := strings.Cut(part, ";")
		if !ok {
			continue
		}
		for param := range strings.SplitSeq(params, ";") {
			k, v, ok := strings.Cut(strings.TrimSpace(param), "=")
			if ok && strings.EqualFold(strings.TrimSpace(k), "rel") && strings.Trim(strings.TrimSpace(v), `"`) == "next" {
				return true
			}
		}
	}
	return false
}

func (g *Gateway) serveGitHubAccounts(w http.ResponseWriter, r *http.Request) {
	account, ok := g.gitHubCallerAccount(w, r)
	if !ok {
		return
	}
	rows, err := g.store.Credentials().GitIdentitiesForDelivery(r.Context(), account, g.gitIdentityDeliveryReader(account))
	if err != nil {
		writeGitHubError(w, r, err)
		return
	}
	accounts := make([]gitHubAccountInfo, 0, len(rows))
	for _, row := range rows {
		if !row.Material.Token.Valid() {
			continue
		}
		login, owners := g.gitHubOwners(r.Context(), row.ID, row.Material.Login, row.Material.Token)
		accounts = append(accounts, gitHubAccountInfo{
			ID:     row.ID,
			Login:  login,
			Name:   cmp.Or(row.Label, row.Name),
			Owners: owners,
		})
	}
	network.WriteJSON(w, struct {
		Accounts []gitHubAccountInfo `json:"accounts"`
	}{Accounts: accounts})
}

func (g *Gateway) gitHubOwners(ctx context.Context, id, login string, token native.GitHubToken) (string, []string) {
	key := gitHubOwnerKey{identity: id, tokenHash: token.Digest()}
	now := g.wallNow()

	g.gitHubCache.mu.Lock()
	entry, cached := g.gitHubCache.owners[key]
	g.gitHubCache.mu.Unlock()
	if cached && now.Before(entry.expires) {
		return entry.login, slices.Clone(entry.owners)
	}

	if login == "" {
		var user struct {
			Login string `json:"login"`
		}
		if _, err := g.gitHubGetAuthorized(ctx, token, "/user", "read the GitHub user", &user); err == nil {
			login = user.Login
		} else if ctx.Err() == nil {
			if event := obs.From(ctx); event != nil {
				event.Fail(err)
			}
		}
	}

	owners := make([]string, 0, 1)
	seen := map[string]bool{}
	addOwner := func(name string) {
		if name == "" {
			return
		}
		lower := strings.ToLower(name)
		if seen[lower] {
			return
		}
		seen[lower] = true
		owners = append(owners, name)
	}
	addOwner(login)

	var fetchErr error
	for page := 1; page <= gitHubMaxPages; page++ {
		var orgs []struct {
			Login string `json:"login"`
		}
		header, err := g.gitHubGetAuthorized(ctx, token, fmt.Sprintf("/user/orgs?per_page=100&page=%d", page), "list GitHub organizations", &orgs)
		if err != nil {
			fetchErr = err
			if ctx.Err() == nil {
				if event := obs.From(ctx); event != nil {
					event.Fail(err)
				}
			}
			break
		}
		for _, org := range orgs {
			addOwner(org.Login)
		}
		if !gitHubHasNextPage(header.Get("Link")) {
			break
		}
	}

	if fetchErr == nil && ctx.Err() == nil {
		g.gitHubCache.mu.Lock()
		if g.gitHubCache.owners == nil {
			g.gitHubCache.owners = make(map[gitHubOwnerKey]gitHubCachedOwners)
		}
		for k, v := range g.gitHubCache.owners {
			if !now.Before(v.expires) {
				delete(g.gitHubCache.owners, k)
			}
		}
		if len(g.gitHubCache.owners) < gitHubMaxCacheSize {
			g.gitHubCache.owners[key] = gitHubCachedOwners{login: login, owners: slices.Clone(owners), expires: now.Add(gitHubOwnersTTL)}
		}
		g.gitHubCache.mu.Unlock()
	}
	return login, owners
}

func (g *Gateway) serveGitHubRepos(w http.ResponseWriter, r *http.Request) {
	account, ok := g.gitHubCallerAccount(w, r)
	if !ok {
		return
	}
	query := r.URL.Query()
	identity, err := g.gitHubIdentityFor(r.Context(), account, query.Get("account"))
	if err != nil {
		writeGitHubError(w, r, err)
		return
	}
	q := strings.TrimSpace(query.Get("q"))
	cursor := strings.TrimSpace(query.Get("cursor"))
	page := 1
	if cursor != "" {
		page, err = strconv.Atoi(cursor)
		if err != nil || page < 1 || page > 1000 {
			badRequest(w, "invalid cursor")
			return
		}
	}
	result, err := g.gitHubRepos(r.Context(), identity, q, cursor, page)
	if err != nil {
		writeGitHubError(w, r, err)
		return
	}
	network.WriteJSON(w, result)
}

func (g *Gateway) gitHubRepos(ctx context.Context, identity state.GitIdentity, q, cursor string, startPage int) (gitHubReposResponse, error) {
	token := identity.Secret.GHToken
	key := gitHubRepoKey{identity: identity.ID, tokenHash: sha256.Sum256([]byte(token)), q: q, cursor: cursor}
	now := g.wallNow()

	g.gitHubCache.mu.Lock()
	entry, cached := g.gitHubCache.repos[key]
	g.gitHubCache.mu.Unlock()
	if cached && now.Before(entry.expires) {
		return gitHubReposResponse{Repos: slices.Clone(entry.value.Repos), Next: entry.value.Next}, nil
	}

	needle := strings.ToLower(q)
	maxPages := 1
	if needle != "" {
		maxPages = gitHubMaxPages
	}
	repos := make([]gitHubRepoInfo, 0)
	next := ""
	for i := range maxPages {
		page := startPage + i
		var raw []struct {
			Name          string `json:"name"`
			Private       bool   `json:"private"`
			DefaultBranch string `json:"default_branch"`
			CloneURL      string `json:"clone_url"`
			PushedAt      string `json:"pushed_at"`
			Owner         struct {
				Login string `json:"login"`
			} `json:"owner"`
		}
		path := fmt.Sprintf("/user/repos?sort=pushed&direction=desc&per_page=100&page=%d&affiliation=owner,collaborator,organization_member", page)
		header, err := g.gitHubGet(ctx, token, path, "list GitHub repositories", &raw)
		if err != nil {
			return gitHubReposResponse{}, err
		}
		for _, item := range raw {
			if needle != "" && !strings.Contains(strings.ToLower(item.Owner.Login+"/"+item.Name), needle) {
				continue
			}
			repos = append(repos, gitHubRepoInfo{
				Owner:         item.Owner.Login,
				Name:          item.Name,
				Private:       item.Private,
				DefaultBranch: item.DefaultBranch,
				CloneURL:      item.CloneURL,
				PushedAt:      item.PushedAt,
			})
		}
		hasNext := gitHubHasNextPage(header.Get("Link"))
		if !hasNext {
			next = ""
			break
		}
		next = strconv.Itoa(page + 1)
		if needle != "" && len(repos) >= gitHubSearchPageSize {
			break
		}
	}

	result := gitHubReposResponse{Repos: repos, Next: next}
	if ctx.Err() == nil {
		g.gitHubCache.mu.Lock()
		if g.gitHubCache.repos == nil {
			g.gitHubCache.repos = make(map[gitHubRepoKey]gitHubCachedRepos)
		}
		for k, v := range g.gitHubCache.repos {
			if !now.Before(v.expires) {
				delete(g.gitHubCache.repos, k)
			}
		}
		if len(g.gitHubCache.repos) < gitHubMaxCacheSize {
			g.gitHubCache.repos[key] = gitHubCachedRepos{
				value:   gitHubReposResponse{Repos: slices.Clone(repos), Next: next},
				expires: now.Add(gitHubReposTTL),
			}
		}
		g.gitHubCache.mu.Unlock()
	}
	return result, nil
}

func (g *Gateway) serveGitHubBranches(w http.ResponseWriter, r *http.Request) {
	account, ok := g.gitHubCallerAccount(w, r)
	if !ok {
		return
	}
	query := r.URL.Query()
	owner, name := query.Get("owner"), query.Get("name")
	if !validGitHubOwner(owner) || !validGitHubRepoName(name) {
		badRequest(w, "valid owner and repository name are required")
		return
	}
	identity, err := g.gitHubIdentityFor(r.Context(), account, query.Get("account"))
	if err != nil {
		writeGitHubError(w, r, err)
		return
	}
	repoPath := "/repos/" + url.PathEscape(owner) + "/" + url.PathEscape(name)
	var meta struct {
		DefaultBranch string `json:"default_branch"`
	}
	if _, err := g.gitHubGet(r.Context(), identity.Secret.GHToken, repoPath, "read repository metadata", &meta); err != nil {
		writeGitHubError(w, r, err)
		return
	}
	branches := make([]string, 0)
	seen := map[string]bool{}
	for page := 1; page <= gitHubMaxPages; page++ {
		var raw []struct {
			Name string `json:"name"`
		}
		header, err := g.gitHubGet(r.Context(), identity.Secret.GHToken, fmt.Sprintf("%s/branches?per_page=100&page=%d", repoPath, page), "list repository branches", &raw)
		if err != nil {
			writeGitHubError(w, r, err)
			return
		}
		for _, item := range raw {
			if item.Name != "" && !seen[item.Name] {
				seen[item.Name] = true
				branches = append(branches, item.Name)
			}
		}
		if !gitHubHasNextPage(header.Get("Link")) {
			break
		}
	}
	if idx := slices.Index(branches, meta.DefaultBranch); idx > 0 {
		branches[0], branches[idx] = branches[idx], branches[0]
	}
	network.WriteJSON(w, gitHubBranchesResponse{Branches: branches, DefaultBranch: meta.DefaultBranch})
}

func (g *Gateway) serveGitHubCheckout(w http.ResponseWriter, r *http.Request) {
	query := r.URL.Query()
	owner, name := query.Get("owner"), query.Get("name")
	if !validGitHubOwner(owner) || !validGitHubRepoName(name) {
		badRequest(w, "valid owner and repository name are required")
		return
	}
	readFolders(w, r, 4*time.Second, folderReadSlots, func(ctx context.Context) (gitHubCheckoutResponse, error) {
		path, reuse := g.resolveProjectPath(ctx, network.NormalizeProjectOrigin(g.cloneURLForGitHub(owner, name)), name)
		return gitHubCheckoutResponse{Path: path, Reuse: reuse}, ctx.Err()
	})
}

// gitHubGitEnv injects the token only for this one git invocation against expectedCloneURL's host,
// via process-scoped GIT_CONFIG_* env vars so it never enters argv, ps, gitError.args or .git/config.
func gitHubGitEnv(remoteURL, expectedCloneURL, token string) []string {
	if !validGitHubToken(token) {
		return nil
	}
	u, err := url.Parse(remoteURL)
	if err != nil || (u.Scheme != "http" && u.Scheme != "https") || u.Host == "" {
		return nil
	}
	expected, err := url.Parse(expectedCloneURL)
	if err != nil || !strings.EqualFold(u.Scheme, expected.Scheme) || !strings.EqualFold(u.Host, expected.Host) {
		return nil
	}
	prefix := u.Scheme + "://" + u.Host + "/"
	auth := base64.StdEncoding.EncodeToString([]byte("x-access-token:" + token))
	return []string{
		"GIT_CONFIG_COUNT=2",
		"GIT_CONFIG_KEY_0=credential.helper",
		"GIT_CONFIG_VALUE_0=",
		"GIT_CONFIG_KEY_1=http." + prefix + ".extraHeader",
		"GIT_CONFIG_VALUE_1=Authorization: Basic " + auth,
	}
}

func (g *Gateway) gitHubStartIdentity(ctx context.Context, actor session.Actor, input chatStartRequest) (state.GitIdentity, error) {
	gh := input.GitHub
	if input.Resume != "" || input.AgentSessionID != "" {
		return state.GitIdentity{}, errResumeOwnFolder
	}
	if actor.Chat != "" || !actor.CanStartNewFolder() || !actor.HasAccount() || actor.User == "" {
		return state.GitIdentity{}, errGitHubForbidden
	}
	if !validGitHubOwner(gh.Owner) || !validGitHubRepoName(gh.Name) {
		return state.GitIdentity{}, gitHubInputError("valid GitHub owner and repository name are required")
	}
	if gh.Branch != "" && !validGitBranch(gh.Branch) {
		return state.GitIdentity{}, gitHubInputError("invalid branch name")
	}
	return g.gitHubIdentityFor(ctx, actor.User, gh.Account)
}

func (g *Gateway) prepareGitHubStart(ctx context.Context, actor session.Actor, input *chatStartRequest) error {
	if input.GitHub == nil {
		return nil
	}
	identity, err := g.gitHubStartIdentity(ctx, actor, *input)
	if err != nil {
		return err
	}
	gh := input.GitHub
	if !gitAvailable() {
		return &gitHubCheckoutError{errors.New("git is not installed on this machine")}
	}
	origin := g.cloneURLForGitHub(gh.Owner, gh.Name)
	token := identity.Secret.GHToken
	var cloneArgs []string
	if gh.Branch != "" {
		cloneArgs = []string{"--branch", gh.Branch}
	}
	top, reuse, err := g.ensureProjectCheckout(ctx, origin, "", gh.Name, gitHubGitEnv(origin, origin, token), cloneArgs)
	if err != nil {
		return &gitHubCheckoutError{errors.New(redactToken(err.Error(), token))}
	}
	if reuse && gh.Branch != "" {
		// An existing checkout on another branch is never switched: the chat gets its own worktree.
		if input.Worktree == "" {
			if current, _ := network.GitLine(ctx, top, "symbolic-ref", "--short", "-q", "HEAD"); current != gh.Branch {
				input.Worktree, input.WorktreeName = "new", cmp.Or(input.WorktreeName, gh.Branch)
			}
		}
		if input.Worktree == "new" {
			if err := fetchGitHubBranch(ctx, top, origin, token, gh.Branch); err != nil {
				return &gitHubCheckoutError{errors.New(redactToken(err.Error(), token))}
			}
			input.worktreeBase = "refs/remotes/origin/" + gh.Branch
			// The main folder's uncommitted changes belong to its own branch, not this one.
			input.Carry = false
		}
	}
	if g.options.Library.Store != nil {
		if key, _, _, err := projectartifacts.PackIdentity(ctx, g.store, top); err == nil && key != "" {
			g.projectsService().ProjectPackState(ctx, key, top)
		}
	}
	input.Directory = top
	return nil
}

func fetchGitHubBranch(ctx context.Context, top, expectedOrigin, token, branch string) error {
	remoteURL, _ := network.GitLine(ctx, top, "remote", "get-url", "origin")
	env := gitHubGitEnv(remoteURL, expectedOrigin, token)
	refspec := "+refs/heads/" + branch + ":refs/remotes/origin/" + branch
	_, err := network.RunGitEnv(ctx, gitSlowTimeout, top, env, "fetch", "--quiet", "origin", "--", refspec)
	return err
}
