package gateway

import (
	"context"
	"errors"
	"net/http"
	"os"
	"path"
	"path/filepath"
	"slices"
	"strings"
	"sync"
	"time"

	"github.com/olegpustovit/agentpack/internal/cache"
	"github.com/olegpustovit/agentpack/internal/environment"
	"github.com/olegpustovit/agentpack/internal/mcp"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/paths"
	"github.com/olegpustovit/agentpack/internal/registry"
	"github.com/olegpustovit/agentpack/internal/session"
	"golang.org/x/sync/errgroup"
	"golang.org/x/sync/singleflight"
)

func (g *Gateway) registerProjects(mux routeRegistrar) {
	mux.HandleFunc("GET /api/recent", g.serveRecent)
	mux.HandleFunc("DELETE /api/recent", g.serveForgetRecent)
	mux.HandleFunc("GET /api/packages", g.servePackages)
	mux.HandleFunc("PUT /api/projects/settings", g.saveProjectSettings)
	mux.HandleFunc("GET /api/projects/mcp-command", g.serveProjectMCPCommand)
	mux.HandleFunc("GET /api/projects", g.serveProjects)
	mux.HandleFunc("POST /api/projects/pack", g.serveProjectPack)
	mux.HandleFunc("GET /api/projects/files", g.serveProjectFiles)
	mux.HandleFunc("GET /api/projects/artifacts", g.serveProjectArtifacts)
	mux.HandleFunc("POST /api/projects/artifacts/extract", g.serveExtractProjectArtifacts)
	mux.HandleFunc("POST /api/projects/artifacts/put-back", g.servePutBackProjectArtifacts)
	mux.HandleFunc("GET /api/folders", g.serveFolders)
	mux.HandleFunc("POST /api/folders", serveCreateFolder)
	mux.HandleFunc("GET /api/folders/found", g.serveFoundFolders)
	mux.HandleFunc("POST /api/packages", g.serveInstallPackage)
	mux.HandleFunc("DELETE /api/packages", g.serveRemovePackage)
	mux.HandleFunc("POST /api/mcp/servers", g.serveInstallMCP)
}

func (g *Gateway) serveRecent(w http.ResponseWriter, r *http.Request) {
	value, err := g.meshRecent(r.Context(), r.URL.Query().Get("node"))
	if err != nil {
		meshReadError(w, r, err)
		return
	}
	network.WriteJSON(w, value)
}

func (g *Gateway) serveForgetRecent(w http.ResponseWriter, r *http.Request) {
	var input struct {
		Directory string `json:"directory"`
		Harness   string `json:"harness"`
		Mode      string `json:"mode"`
	}
	if !network.ReadJSON(w, r, &input) {
		return
	}
	if err := network.ForgetRecent(r.Context(), g.store, session.SessionInfo{Directory: input.Directory, Harness: input.Harness, Mode: input.Mode}); err != nil {
		fail(w, r, err)
		return
	}
	network.WriteJSON(w, map[string]bool{"forgotten": true})
}

func (g *Gateway) servePackages(w http.ResponseWriter, r *http.Request) {
	directory := r.URL.Query().Get("directory")
	if !g.knownDirectory(r.Context(), directory) {
		http.Error(w, "choose a recent folder from this node", 400)
		return
	}
	contents, err := g.options.Packages(r.Context(), directory)
	if err != nil {
		fail(w, r, err)
		return
	}
	network.WriteJSON(w, contents.Packages)
}

func (g *Gateway) serveProjects(w http.ResponseWriter, r *http.Request) {
	directory := r.URL.Query().Get("directory")
	if directory != "" && !filepath.IsAbs(directory) {
		badRequest(w, errFolderPath.Error())
		return
	}
	value, err := g.projects(r.Context(), directory)
	if err != nil {
		fail(w, r, err)
		return
	}
	network.WriteJSON(w, value)
}

func (g *Gateway) serveInstallPackage(w http.ResponseWriter, r *http.Request) {
	var input struct {
		Directory     string `json:"directory"`
		Spec          string `json:"spec"`
		PreviewDigest string `json:"preview_digest"`
		Restart       *bool  `json:"restart"`
	}
	if !network.ReadJSON(w, r, &input) {
		return
	}
	if !g.knownDirectory(r.Context(), input.Directory) || input.Spec == "" {
		http.Error(w, "choose a recent folder and package", 400)
		return
	}
	isLibrary := strings.HasPrefix(strings.TrimSpace(input.Spec), cache.LibraryModulePrefix)
	if isLibrary && !g.allowProjectArtifacts(w, r) {
		return
	}
	if err := g.options.Install(r.Context(), input.Directory, input.Spec, input.Restart == nil || *input.Restart, input.PreviewDigest); err != nil {
		if isLibrary {
			writeProjectArtifactError(w, r, err)
			return
		}
		if errors.Is(err, registry.ErrPreviewChanged) {
			http.Error(w, err.Error(), http.StatusConflict)
			return
		}
		fail(w, r, err)
		return
	}
	network.WriteJSON(w, map[string]bool{"installed": true})
}

func (g *Gateway) serveRemovePackage(w http.ResponseWriter, r *http.Request) {
	var input struct {
		Directory string `json:"directory"`
		Module    string `json:"module"`
	}
	if !network.ReadJSON(w, r, &input) {
		return
	}
	if !g.knownDirectory(r.Context(), input.Directory) {
		http.Error(w, "project folder not found", http.StatusNotFound)
		return
	}
	if strings.TrimSpace(input.Module) == "" {
		badRequest(w, "choose a direct package dependency")
		return
	}
	g.applyProjectSettings(w, r, ProjectSettingsInput{Directory: input.Directory, RemoveModule: input.Module})
}

func (g *Gateway) serveInstallMCP(w http.ResponseWriter, r *http.Request) {
	var input struct {
		registry.MCPServerInput
		Directory string `json:"directory"`
		Restart   *bool  `json:"restart"`
	}
	if !network.ReadJSON(w, r, &input) {
		return
	}
	if !g.knownDirectory(r.Context(), input.Directory) || input.Name == "" {
		http.Error(w, "choose a recent folder and MCP server", 400)
		return
	}
	err := g.options.InstallMCP(r.Context(), input.Directory, input.MCPServerInput, input.Restart == nil || *input.Restart)
	if err != nil {
		fail(w, r, err)
		return
	}
	network.WriteJSON(w, map[string]bool{"installed": true})
}

type ProjectLaunch struct {
	Harness  string    `json:"harness"`
	Mode     string    `json:"mode"`
	LastUsed time.Time `json:"last_used"`
}

// ProjectRow represents one repository or standalone pack folder.
type ProjectRow struct {
	Key               string                   `json:"key"`
	Pack              PackState                `json:"pack"`
	Checkouts         []ProjectCheckout        `json:"checkouts"`
	Directory         string                   `json:"directory"`
	Name              string                   `json:"name"`
	ProjectOrigin     string                   `json:"project_origin,omitempty"`
	FolderID          string                   `json:"folder_id"`
	Available         bool                     `json:"available"`
	UnavailableReason string                   `json:"unavailable_reason"`
	DetailsDeferred   bool                     `json:"details_deferred,omitempty"`
	LastUsed          time.Time                `json:"last_used"`
	Launches          []ProjectLaunch          `json:"launches"`
	Packages          []network.ProjectPackage `json:"packages"`
	MCP               []network.ProjectMCP     `json:"mcp"`
	Modes             []network.ProjectMode    `json:"modes"`
	Error             string                   `json:"error"`
	// Git is the folder's checkout state; absent when it is not a repository or git is missing.
	Git *ProjectGit `json:"git,omitempty"`
}

type ProjectCheckout struct {
	Directory         string `json:"directory"`
	Kind              string `json:"kind"`
	AgentpackWorktree bool   `json:"agentpack_worktree"`
	Branch            string `json:"branch"`
	Dirty             int    `json:"dirty"`
	Sessions          int    `json:"sessions"`
	Main              string `json:"main"`
	Node              string `json:"node"`
	lastUsed          time.Time
	git               bool
}

type ProjectGit struct {
	Branch    string `json:"branch,omitempty"`
	Head      string `json:"head"`
	Dirty     int    `json:"dirty"`
	untracked int
}

// projectGit caches a folder’s checkout metadata for 30 seconds.
func projectGit(ctx context.Context, directory string, full bool) *ProjectGit {
	projectGitMu.Lock()
	cached, ok := projectGitCache[directory]
	projectGitMu.Unlock()
	if ok && time.Since(cached.at) < projectGitTTL && (cached.full || !full) {
		return cached.git
	}
	var git *ProjectGit
	if full {
		if status, err := readStatus(ctx, directory); err == nil && status.Head != "" {
			git = &ProjectGit{Branch: status.Branch, Head: status.Head, Dirty: status.Dirty, untracked: status.Untracked}
		}
	} else {
		// Status can execute commands configured by a checkout. Browsing a folder
		// before it has been used only needs HEAD and the branch.
		branch, _ := gitLine(ctx, directory, "symbolic-ref", "--quiet", "--short", "HEAD")
		head, _ := gitLine(ctx, directory, "rev-parse", "--verify", "HEAD")
		if branch != "" || head != "" {
			git = &ProjectGit{Branch: branch, Head: head}
		}
	}
	if ctx.Err() != nil {
		return git
	}
	projectGitMu.Lock()
	if cached := projectGitCache[directory]; !full && cached.full && time.Since(cached.at) < projectGitTTL {
		projectGitMu.Unlock()
		return cached.git
	}
	projectGitCache[directory] = struct {
		at   time.Time
		git  *ProjectGit
		full bool
	}{time.Now(), git, full}
	projectGitMu.Unlock()
	return git
}

var (
	projectGitMu    sync.Mutex
	projectGitCache = map[string]struct {
		at   time.Time
		git  *ProjectGit
		full bool
	}{}
)

const projectReadConcurrency = 4

const projectGitWait = time.Second
const projectGitTTL = 30 * time.Second

var projectGitReads singleflight.Group
var projectStatusSlots = make(chan struct{}, projectReadConcurrency)

func sessionFilesDeferred(info session.SessionInfo) bool {
	return paths.RequiresUserAccess(info.WorktreeOf) || environment.ProjectRequiresUserAccess(info.Directory, info.DefinitionRoot) || backgroundGitDeferred(info.Directory)
}

func (g *Gateway) projects(ctx context.Context, selected string) ([]ProjectRow, error) {
	if selected != "" {
		selected = filepath.Clean(selected)
	}
	recent, err := network.RecentIn(ctx, g.store.Reader)
	if err != nil {
		return nil, err
	}
	var folders []network.RecentFolder
	for _, info := range recent {
		explicit := selected != "" && filepath.Clean(info.Directory) == filepath.Clean(selected)
		folder := network.RecentFolder{SessionInfo: info}
		folder.CheckAvailability(explicit)
		if !explicit && folder.Available && !folder.DetailsDeferred {
			folder.DetailsDeferred = environment.ProjectRequiresUserAccess(info.Directory, "") || backgroundGitDeferred(info.Directory)
		}
		folders = append(folders, folder)
	}
	sessions, err := g.worktreeSessions(ctx)
	if err != nil {
		return nil, err
	}
	rows, err := g.projectRows(ctx, folders, sessions, selected)
	if err != nil || !gitAvailable() {
		return rows, err
	}
	var wg sync.WaitGroup
	for i := range rows {
		row := &rows[i]
		if row.Available && !row.DetailsDeferred {
			wg.Go(func() { row.Git = projectStatus(ctx, row.Directory) })
		}
		for j := range row.Checkouts {
			checkout := &row.Checkouts[j]
			if !checkout.git || backgroundGitDeferred(checkout.Directory) {
				continue
			}
			wg.Go(func() {
				if status := projectStatus(ctx, checkout.Directory); status != nil {
					checkout.Branch = status.Branch
					checkout.Dirty = status.Dirty + status.untracked
				}
			})
		}
	}
	wg.Wait()
	return rows, nil
}

// Slow checkouts refresh their last known state in the background. New reads have a bounded wait.
func projectStatus(ctx context.Context, directory string) *ProjectGit {
	read := projectGitReads.DoChan(directory, func() (any, error) {
		timer := time.NewTimer(projectGitWait)
		defer timer.Stop()
		select {
		case projectStatusSlots <- struct{}{}:
		case <-timer.C:
			return (*ProjectGit)(nil), nil
		}
		defer func() { <-projectStatusSlots }()
		return projectGit(context.WithoutCancel(ctx), directory, true), nil
	})
	projectGitMu.Lock()
	last, known := projectGitCache[directory]
	projectGitMu.Unlock()
	if known && last.full {
		return last.git
	}
	timer := time.NewTimer(projectGitWait)
	defer timer.Stop()
	select {
	case result := <-read:
		return result.Val.(*ProjectGit)
	case <-timer.C:
		return last.git
	case <-ctx.Done():
		return last.git
	}
}

type projectIdentityInput struct {
	directory, folderID, node string
}

type projectIdentity struct {
	key, common string
}

var projectIdentityCache = map[projectIdentityInput]struct {
	at       time.Time
	identity projectIdentity
}{}

func checkoutIdentity(ctx context.Context, git, node string, folder network.RecentFolder) projectIdentity {
	if !folder.Available || folder.DetailsDeferred {
		if folder.ProjectKey != "" {
			return projectIdentity{key: folder.ProjectKey}
		}
		return projectIdentity{key: folder.ProjectOrigin}
	}
	input := projectIdentityInput{filepath.Clean(folder.Directory), folder.FolderID, node}
	projectGitMu.Lock()
	cached, ok := projectIdentityCache[input]
	projectGitMu.Unlock()
	if ok && time.Since(cached.at) < projectGitTTL {
		return cached.identity
	}
	key := network.ProjectKey(ctx, git, node, input.directory)
	identity := projectIdentity{key: key}
	if common, ok := strings.CutPrefix(key, "local:"+node+":"); ok {
		identity.common = common
	} else if key != "" && !strings.HasPrefix(key, "dir:") {
		identity.common = network.ProjectCommonDir(ctx, git, input.directory)
	}
	if ctx.Err() == nil {
		projectGitMu.Lock()
		projectIdentityCache[input] = struct {
			at       time.Time
			identity projectIdentity
		}{time.Now(), identity}
		projectGitMu.Unlock()
	}
	return identity
}

func projectIdentities(ctx context.Context, node string, folders []network.RecentFolder) map[string]projectIdentity {
	git, _ := paths.LookPathForBackground("git")
	identities := make(map[string]projectIdentity, len(folders))
	seen := map[string]bool{}
	var mu sync.Mutex
	var reads errgroup.Group
	reads.SetLimit(projectReadConcurrency)
	for _, folder := range folders {
		dir := filepath.Clean(folder.Directory)
		if seen[dir] {
			continue
		}
		seen[dir] = true
		reads.Go(func() error {
			identity := checkoutIdentity(ctx, git, node, folder)
			mu.Lock()
			identities[dir] = identity
			mu.Unlock()
			return nil
		})
	}
	_ = reads.Wait()
	return identities
}

func (g *Gateway) projectRows(ctx context.Context, folders []network.RecentFolder, sessions []session.SessionInfo, selected string) ([]ProjectRow, error) {
	node, err := g.store.NodeID(ctx)
	if err != nil {
		return nil, err
	}
	forgotten, err := network.ForgottenCheckouts(ctx, g.store.Reader)
	if err != nil {
		return nil, err
	}
	slices.SortStableFunc(folders, func(a, b network.RecentFolder) int { return b.LastUsed.Compare(a.LastUsed) })
	identities := projectIdentities(ctx, node, folders)
	repos := map[string]*[]worktreeEntry{}
	var reads errgroup.Group
	reads.SetLimit(projectReadConcurrency)
	for _, folder := range folders {
		common := identities[filepath.Clean(folder.Directory)].common
		if common == "" || repos[common] != nil {
			continue
		}
		entries := new([]worktreeEntry)
		repos[common] = entries
		reads.Go(func() error {
			readCtx, cancel := context.WithTimeout(ctx, 2*time.Second)
			defer cancel()
			*entries, _ = listWorktrees(readCtx, folder.Directory)
			return nil
		})
	}
	_ = reads.Wait()

	type projectGroup struct {
		row       ProjectRow
		checkouts map[string]int
		folders   map[string]network.RecentFolder
		repos     map[string]bool
	}
	groups := map[string]*projectGroup{}
	roots := g.trustedWorkspaces(ctx)
	for _, folder := range folders {
		dir := filepath.Clean(folder.Directory)
		identity := identities[dir]
		realDir := dir
		if identity.common != "" || len(forgotten) != 0 && folder.Available && !folder.DetailsDeferred {
			if real, err := filepath.EvalSymlinks(dir); err == nil {
				realDir = real
			}
		}
		if selected != dir && forgotten[realDir] && folder.NodeID == "" {
			continue
		}
		if identity.key == "" && dir != selected && !folder.DetailsDeferred {
			continue
		}
		if dir != selected && !folder.Available && !folder.DetailsDeferred && (folder.WorktreeOf != "" || identity.key != "" && !strings.HasPrefix(identity.key, "dir:")) {
			// Removing a checkout leaves its chats in history. A vanished path is no longer a checkout.
			if _, err := os.Stat(dir); errors.Is(err, os.ErrNotExist) {
				continue
			}
		}
		groupKey := identity.key
		if groupKey == "" {
			groupKey = dir
		}
		group := groups[groupKey]
		if group == nil {
			group = &projectGroup{row: ProjectRow{Key: identity.key, LastUsed: folder.LastUsed, Launches: []ProjectLaunch{},
				Packages: []network.ProjectPackage{}, MCP: []network.ProjectMCP{}, Modes: []network.ProjectMode{}, Checkouts: []ProjectCheckout{},
				Pack: PackState{Location: "none", State: "none"}}, checkouts: map[string]int{}, folders: map[string]network.RecentFolder{}, repos: map[string]bool{}}
			groups[groupKey] = group
		}
		row := &group.row
		if folder.Harness != "" && !slices.ContainsFunc(row.Launches, func(launch ProjectLaunch) bool {
			return launch.Harness == folder.Harness && launch.Mode == folder.Mode
		}) {
			row.Launches = append(row.Launches, ProjectLaunch{Harness: folder.Harness, Mode: folder.Mode, LastUsed: folder.LastUsed})
		}
		if entries := repos[identity.common]; entries != nil && !group.repos[identity.common] {
			group.repos[identity.common] = true
			for i, entry := range *entries {
				if _, present := group.checkouts[entry.path]; entry.bare || entry.prunable || present {
					continue
				}
				checkout := ProjectCheckout{Directory: entry.path, Kind: "main", Main: (*entries)[0].path, Branch: entry.branch, Node: node, git: true}
				if i != 0 {
					checkout.Kind = "worktree"
					checkout.AgentpackWorktree = slices.ContainsFunc(roots, func(root string) bool { return insideWorktrees(root, entry.path) })
				}
				group.checkouts[entry.path] = len(row.Checkouts)
				row.Checkouts = append(row.Checkouts, checkout)
			}
		}
		root := checkoutContaining(group.checkouts, realDir)
		if root == "" && realDir != dir {
			root = checkoutContaining(group.checkouts, dir)
		}
		if root == "" {
			root = dir
			group.checkouts[root] = len(row.Checkouts)
			checkout := ProjectCheckout{Directory: root, Kind: "main", Main: root, Node: node}
			if folder.WorktreeOf != "" {
				checkout.Kind, checkout.Main, checkout.AgentpackWorktree = "worktree", folder.WorktreeOf, true
			}
			row.Checkouts = append(row.Checkouts, checkout)
		}
		if _, ok := group.folders[root]; !ok {
			group.folders[root] = folder
			row.Checkouts[group.checkouts[root]].lastUsed = folder.LastUsed
		}
	}

	rows := make([]ProjectRow, 0, len(groups))
	selectedIndex := slices.IndexFunc(folders, func(folder network.RecentFolder) bool { return filepath.Clean(folder.Directory) == selected })
	for _, group := range groups {
		row := &group.row
		row.Checkouts = slices.DeleteFunc(row.Checkouts, func(checkout ProjectCheckout) bool {
			// Git can still list a forgotten main checkout through a retained worktree.
			return checkout.Directory != selected && forgotten[checkout.Directory] && group.folders[checkout.Directory].NodeID == ""
		})
		if len(row.Checkouts) == 0 {
			continue
		}
		slices.SortStableFunc(row.Checkouts, func(a, b ProjectCheckout) int {
			if (a.Kind == "worktree") != (b.Kind == "worktree") {
				if a.Kind == "worktree" {
					return 1
				}
				return -1
			}
			if order := b.lastUsed.Compare(a.lastUsed); order != 0 {
				return order
			}
			return strings.Compare(a.Directory, b.Directory)
		})
		for i := 1; i < len(row.Checkouts); i++ {
			if row.Checkouts[i].Kind == "main" {
				row.Checkouts[i].Kind = "clone"
			}
		}
		primaryDir := row.Checkouts[0].Directory
		primary, recorded := group.folders[primaryDir]
		if !recorded {
			primary = network.RecentFolder{SessionInfo: session.SessionInfo{Directory: primaryDir}, DetailsDeferred: backgroundGitDeferred(primaryDir)}
			if !primary.DetailsDeferred {
				primary, _ = browsableFolder(primaryDir)
			}
		}
		if selected != "" {
			_, checkout := group.checkouts[selected]
			switch {
			case selectedIndex >= 0 && (checkout || row.Key != "" && row.Key == identities[selected].key):
				primary = folders[selectedIndex]
			case checkout:
				primary, _ = browsableFolder(selected)
			default:
				continue
			}
		}
		row.Directory = filepath.Clean(primary.Directory)
		row.Name = filepath.Base(row.Directory)
		row.FolderID = primary.FolderID
		row.Available = primary.Available
		row.UnavailableReason = primary.UnavailableReason
		row.DetailsDeferred = primary.DetailsDeferred
		if row.Key != "" && !strings.HasPrefix(row.Key, "dir:") && !strings.HasPrefix(row.Key, "local:") {
			row.ProjectOrigin = row.Key
			row.Name = path.Base(row.Key)
		}
		rows = append(rows, *row)
	}

	counts := map[string]int{}
	for _, row := range rows {
		for _, checkout := range row.Checkouts {
			counts[checkout.Directory] = 0
		}
	}
	for _, info := range sessions {
		if info.Transport == "shell" {
			continue
		}
		if root := checkoutContaining(counts, info.Directory); root != "" {
			counts[root]++
		}
	}
	for i := range rows {
		row := &rows[i]
		for j := range row.Checkouts {
			row.Checkouts[j].Sessions = counts[row.Checkouts[j].Directory]
		}
		if !row.Available || row.DetailsDeferred {
			continue
		}
		reads.Go(func() error {
			row.Pack = g.projectPackState(ctx, row.Key, row.Directory)
			if row.Pack.Location != "none" {
				for _, checkout := range row.Checkouts {
					if checkout.Directory == row.Directory || paths.RequiresUserAccess(checkout.Directory) {
						continue
					}
					if err := bindPackCheckout(g.options.Home, row.Key, checkout.Directory); err != nil {
						recordPackError(ctx, "bind discovered checkout", err)
					}
				}
			}
			if g.options.Packages != nil {
				contents, err := g.options.Packages(ctx, row.Directory)
				if err != nil {
					row.Error = err.Error()
					return nil
				}
				row.Packages = append(row.Packages, contents.Packages...)
				row.MCP = append(row.MCP, contents.MCP...)
				row.Modes = append(row.Modes, contents.Modes...)
			}
			return nil
		})
	}
	_ = reads.Wait()
	slices.SortFunc(rows, func(a, b ProjectRow) int {
		if c := strings.Compare(a.Name, b.Name); c != 0 {
			return c
		}
		return strings.Compare(a.Directory, b.Directory)
	})
	return rows, nil
}

func checkoutContaining(checkouts map[string]int, dir string) string {
	for dir = filepath.Clean(dir); ; dir = filepath.Dir(dir) {
		if _, ok := checkouts[dir]; ok {
			return dir
		}
		if dir == filepath.Dir(dir) {
			return ""
		}
	}
}

// Browser project actions can select checkouts discovered through a verified recent repository.
func (g *Gateway) knownProjectCheckout(ctx context.Context, directory string) bool {
	actor, _ := session.ActorFrom(ctx)
	return actor.CanStartNewFolder() && g.recognizedProjectCheckout(ctx, directory)
}

func (g *Gateway) recognizedProjectCheckout(ctx context.Context, directory string) bool {
	if !filepath.IsAbs(directory) || !folderMarker(directory, ".git") {
		return false
	}
	ctx, cancel := context.WithTimeout(ctx, 2*time.Second)
	defer cancel()
	git, _ := paths.LookPathForBackground("git")
	common := network.ProjectCommonDir(ctx, git, directory)
	if common == "" {
		return false
	}
	root, err := filepath.EvalSymlinks(directory)
	if err != nil {
		return false
	}
	entries, err := listWorktrees(ctx, directory)
	if err != nil || !slices.ContainsFunc(entries, func(entry worktreeEntry) bool {
		return !entry.bare && !entry.prunable && (entry.path == root || entry.path == directory)
	}) {
		return false
	}
	recent, err := network.RecentIn(ctx, g.store.Reader)
	if err != nil {
		return false
	}
	for _, folder := range network.RecentFolders(recent) {
		if folder.Available && !folder.DetailsDeferred && !backgroundGitDeferred(folder.Directory) &&
			network.ProjectCommonDir(ctx, git, folder.Directory) == common {
			return true
		}
	}
	return false
}

type ProjectSettingsInput struct {
	Directory    string                     `json:"directory"`
	Add          []string                   `json:"add"`
	RemoveModule string                     `json:"-"`
	Servers      []registry.MCPServerInput  `json:"servers"`
	RenameMCP    map[string]string          `json:"rename_mcp,omitempty"`
	RemoveMCP    []string                   `json:"remove_mcp"`
	Logins       map[string]string          `json:"logins"`
	PluginLogins map[string]mcp.PluginLogin `json:"plugin_logins"`
	MCPEnabled   map[string]bool            `json:"mcp_enabled"`
}

// ProjectMCPRenameError carries a user-facing rejection from the settings transaction.
type ProjectMCPRenameError string

func (err ProjectMCPRenameError) Error() string { return string(err) }

var ErrProjectPluginServerChanged = errors.New("the MCP server changed. Reopen Project Settings and choose it again")
var ErrPackageNotDirect = errors.New("package is not a direct dependency of this project")
var ErrProjectReload = errors.New("project settings saved, but a session could not reload")

func (g *Gateway) serveProjectMCPCommand(w http.ResponseWriter, r *http.Request) {
	query := r.URL.Query()
	directory, name := query.Get("directory"), query.Get("name")
	if name == "" || !g.knownDirectory(r.Context(), directory) {
		badRequest(w, "choose an available project folder and MCP server")
		return
	}
	if g.options.ReadProjectMCP == nil {
		http.Error(w, "project MCP settings are unavailable on this machine", http.StatusServiceUnavailable)
		return
	}
	server, err := g.options.ReadProjectMCP(directory, name)
	if errors.Is(err, os.ErrNotExist) {
		http.Error(w, "project MCP command not found", http.StatusNotFound)
		return
	}
	if err != nil {
		fail(w, r, err)
		return
	}
	network.WriteJSON(w, server)
}

func (g *Gateway) saveProjectSettings(w http.ResponseWriter, r *http.Request) {
	var input ProjectSettingsInput
	if !network.ReadJSON(w, r, &input) {
		return
	}
	// New session may pick any folder a browser can start in, not only folders with a launch.
	if actor, _ := session.ActorFrom(r.Context()); !g.startableDirectory(r.Context(), actor, input.Directory) {
		badRequest(w, "choose an available project folder")
		return
	}
	for _, server := range input.Servers {
		if strings.TrimSpace(server.Name) == "" || (strings.TrimSpace(server.Command) == "") == (strings.TrimSpace(server.URL) == "") {
			badRequest(w, "each MCP server needs a name and either a command or a URL")
			return
		}
	}
	if len(input.Logins)+len(input.PluginLogins) > 0 {
		_, account, ok := credentialAccount(r)
		if !ok {
			http.Error(w, "an enabled account is required for MCP credentials", http.StatusForbidden)
			return
		}
		logins := make(map[string]string, len(input.Logins))
		for rawURL, id := range input.Logins {
			url, ok := g.validateProjectLogin(w, r, account, rawURL, id)
			if !ok {
				return
			}
			if old, exists := logins[url]; exists && old != id {
				badRequest(w, "conflicting logins for the same MCP URL")
				return
			}
			logins[url] = id
		}
		input.Logins = logins
		for name, login := range input.PluginLogins {
			if name == "" || login.Module == "" {
				badRequest(w, "a plugin and its MCP server name are required")
				return
			}
			url, ok := g.validateProjectLogin(w, r, account, login.URL, login.Credential)
			if !ok {
				return
			}
			login.URL = url
			input.PluginLogins[name] = login
		}
		if err := g.writeMCPIndex(r.Context()); err != nil {
			fail(w, r, err)
			return
		}
	}
	g.applyProjectSettings(w, r, input)
}

func (g *Gateway) applyProjectSettings(w http.ResponseWriter, r *http.Request, input ProjectSettingsInput) {
	if g.options.SaveProject == nil {
		http.Error(w, "project settings are unavailable on this machine", http.StatusServiceUnavailable)
		return
	}
	if err := g.options.SaveProject(r.Context(), input); err != nil {
		if errors.Is(err, ErrPackageNotDirect) {
			badRequest(w, ErrPackageNotDirect.Error())
			return
		}
		var renameError ProjectMCPRenameError
		if errors.As(err, &renameError) {
			badRequest(w, renameError.Error())
			return
		}
		if errors.Is(err, ErrProjectPluginServerChanged) {
			http.Error(w, ErrProjectPluginServerChanged.Error(), http.StatusConflict)
			return
		}
		if errors.Is(err, ErrProjectReload) {
			if event := obs.From(r.Context()); event != nil {
				event.Fail(err)
			}
			message := ErrProjectReload.Error() + ". Save again to retry."
			if input.RemoveModule != "" {
				message = "Package removed, but a session could not reload."
			}
			http.Error(w, message, http.StatusBadGateway)
			return
		}
		fail(w, r, err)
		return
	}
	w.WriteHeader(http.StatusNoContent)
}
