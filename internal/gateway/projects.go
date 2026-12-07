package gateway

import (
	"context"
	"errors"
	"net/http"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"sync"
	"time"

	"github.com/olegpustovit/agentpack/internal/environment"
	"github.com/olegpustovit/agentpack/internal/mcp"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/paths"
	"github.com/olegpustovit/agentpack/internal/registry"
	"github.com/olegpustovit/agentpack/internal/session"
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
	if err := g.options.Install(r.Context(), input.Directory, input.Spec, input.Restart == nil || *input.Restart, input.PreviewDigest); err != nil {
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

// ProjectRow is one folder. Launches are unique per harness and mode, newest first.
type ProjectRow struct {
	Pack              PackState                `json:"pack"`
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

type ProjectGit struct {
	Branch string `json:"branch,omitempty"`
	Head   string `json:"head"`
	Dirty  int    `json:"dirty"`
}

// projectGit caches a folder’s checkout metadata for 30 seconds.
func projectGit(ctx context.Context, directory string, full bool) *ProjectGit {
	projectGitMu.Lock()
	cached, ok := projectGitCache[directory]
	projectGitMu.Unlock()
	if ok && time.Since(cached.at) < 30*time.Second && (cached.full || !full) {
		return cached.git
	}
	var git *ProjectGit
	if full {
		if status, err := readStatus(ctx, directory); err == nil && status.Head != "" {
			git = &ProjectGit{Branch: status.Branch, Head: status.Head, Dirty: status.Dirty}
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
	if cached := projectGitCache[directory]; !full && cached.full && time.Since(cached.at) < 30*time.Second {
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

// withoutWorktrees drops agentpack's worktrees: they belong to their main folder's project.
func withoutWorktrees(home string, folders []network.RecentFolder) []network.RecentFolder {
	return slices.DeleteFunc(folders, func(folder network.RecentFolder) bool { return insideWorktrees(home, folder.Directory) })
}

const projectReadConcurrency = 4

const projectGitWait = time.Second

var projectGitReads singleflight.Group

func sessionFilesDeferred(info session.SessionInfo) bool {
	return paths.RequiresUserAccess(info.WorktreeOf) || environment.ProjectRequiresUserAccess(info.Directory, info.DefinitionRoot) || backgroundGitDeferred(info.Directory)
}

func (g *Gateway) projects(ctx context.Context, selected string) ([]ProjectRow, error) {
	recent, err := network.RecentIn(ctx, g.store.Reader)
	if err != nil {
		return nil, err
	}
	explicit := selected != ""
	var folders []network.RecentFolder
	for _, info := range recent {
		if explicit && filepath.Clean(info.Directory) != filepath.Clean(selected) {
			continue
		}
		folder := network.RecentFolder{SessionInfo: info}
		folder.CheckAvailability(explicit)
		if !explicit && folder.Available && !folder.DetailsDeferred {
			folder.DetailsDeferred = environment.ProjectRequiresUserAccess(info.Directory, "") || backgroundGitDeferred(info.Directory)
		}
		folders = append(folders, folder)
	}
	rows, err := projectRows(ctx, withoutWorktrees(g.options.Home, folders), g.options.Packages)
	if err != nil || !gitAvailable() {
		return rows, err
	}
	slots := make(chan struct{}, projectReadConcurrency)
	var wg sync.WaitGroup
	for i := range rows {
		if !rows[i].Available || rows[i].DetailsDeferred {
			continue
		}
		wg.Add(1)
		go func(row *ProjectRow) {
			defer wg.Done()
			if g.options.Library.Store != nil {
				if key, _, _, err := packIdentity(ctx, g.store, row.Directory); err == nil {
					row.Pack = g.projectPackState(ctx, key, row.Directory)
				}
			}
			// One big checkout on a busy machine must not hold the page: a folder read before answers with
			// its last state while the read refreshes it in the background, and a new one waits at most
			// projectGitWait.
			read := projectGitReads.DoChan(row.Directory, func() (any, error) {
				slots <- struct{}{}
				defer func() { <-slots }()
				return projectGit(context.WithoutCancel(ctx), row.Directory, true), nil
			})
			projectGitMu.Lock()
			last, known := projectGitCache[row.Directory]
			projectGitMu.Unlock()
			if known {
				row.Git = last.git
				return
			}
			select {
			case result := <-read:
				row.Git = result.Val.(*ProjectGit)
			case <-time.After(projectGitWait):
			}
		}(&rows[i])
	}
	wg.Wait()
	return rows, nil
}

func projectRows(ctx context.Context, folders []network.RecentFolder, contents func(context.Context, string) (network.ProjectContents, error)) ([]ProjectRow, error) {
	slices.SortStableFunc(folders, func(a, b network.RecentFolder) int { return b.LastUsed.Compare(a.LastUsed) })
	rows := []ProjectRow{}
	index := map[string]int{}
	for _, folder := range folders {
		directory := filepath.Clean(folder.Directory)
		i, ok := index[directory]
		if !ok {
			i = len(rows)
			index[directory] = i
			// The newest launch describes the folder's current identity and availability.
			rows = append(rows, ProjectRow{
				Directory:         directory,
				Name:              filepath.Base(directory),
				FolderID:          folder.FolderID,
				ProjectOrigin:     folder.ProjectOrigin,
				Available:         folder.Available,
				UnavailableReason: folder.UnavailableReason,
				DetailsDeferred:   folder.DetailsDeferred,
				LastUsed:          folder.LastUsed,
				Launches:          []ProjectLaunch{},
				Packages:          []network.ProjectPackage{},
				MCP:               []network.ProjectMCP{},
				Modes:             []network.ProjectMode{},
			})
		}
		row := &rows[i]
		if folder.Harness != "" && !slices.ContainsFunc(row.Launches, func(launch ProjectLaunch) bool {
			return launch.Harness == folder.Harness && launch.Mode == folder.Mode
		}) {
			row.Launches = append(row.Launches, ProjectLaunch{Harness: folder.Harness, Mode: folder.Mode, LastUsed: folder.LastUsed})
		}
	}

	git, _ := paths.LookPathForBackground("git")
	slots := make(chan struct{}, projectReadConcurrency)
	var wg sync.WaitGroup
	for i := range rows {
		if !rows[i].Available || rows[i].DetailsDeferred || contents == nil && git == "" {
			continue
		}
		wg.Add(1)
		go func(row *ProjectRow) {
			defer wg.Done()
			select {
			case slots <- struct{}{}:
			case <-ctx.Done():
				return
			}
			defer func() { <-slots }()
			if git != "" {
				row.ProjectOrigin = network.ProjectOrigin(ctx, git, row.Directory)
			}
			if contents == nil {
				return
			}
			read, err := contents(ctx, row.Directory)
			if err != nil {
				row.Error = err.Error()
				return
			}
			row.Packages = append([]network.ProjectPackage{}, read.Packages...)
			row.MCP = append([]network.ProjectMCP{}, read.MCP...)
			row.Modes = append([]network.ProjectMode{}, read.Modes...)
		}(&rows[i])
	}
	wg.Wait()

	slices.SortFunc(rows, func(a, b ProjectRow) int {
		if c := strings.Compare(a.Name, b.Name); c != 0 {
			return c
		}
		return strings.Compare(a.Directory, b.Directory)
	})
	return rows, nil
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
	if !g.knownDirectory(r.Context(), input.Directory) {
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
