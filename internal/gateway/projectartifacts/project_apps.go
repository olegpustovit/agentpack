package projectartifacts

import (
	"bytes"
	"context"
	"crypto/subtle"
	"database/sql"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net"
	"net/http"
	"os"
	"path/filepath"
	"slices"
	"strconv"
	"strings"
	"time"

	"github.com/olegpustovit/agentpack/internal/gateway/mesh"
	"github.com/olegpustovit/agentpack/internal/manifest"
	"github.com/olegpustovit/agentpack/internal/native"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/paths"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state"
	packSync "github.com/olegpustovit/agentpack/internal/sync"
)

const AppsPath = "/api/projects/apps"
const AppEnvPath = "/api/projects/app-env"

type appProject struct {
	key, checkout, repo, source, folderID string
	offline                               bool
	config                                manifest.AppConfig
}

type appEnvView struct {
	Name     string  `json:"name"`
	Secret   bool    `json:"secret"`
	Optional bool    `json:"optional"`
	Bound    bool    `json:"bound"`
	Value    *string `json:"value,omitempty"`
	Next     string  `json:"next,omitempty"`
	Removed  bool    `json:"removed,omitempty"`
}

type appCopy struct {
	state.AppInstance
	URL            string `json:"url,omitempty"`
	Branch         string `json:"branch,omitempty"`
	Own            bool   `json:"own,omitempty"`
	ListeningPorts []int  `json:"listening_ports,omitempty"`
}

type appView struct {
	*manifest.AppSpec
	Name      string    `json:"name"`
	Instance  *appCopy  `json:"instance,omitempty"`
	Instances []appCopy `json:"instances"`
}

type appRequest struct {
	Directory  string          `json:"directory"`
	App        json.RawMessage `json:"app"`
	Entry      json.RawMessage `json:"entry"`
	Credential json.RawMessage `json:"credential_id"`
	Restart    bool            `json:"restart"`
	RequestID  string          `json:"request_id"`
}

func (g *Service) registerProjectApps(mux interface {
	HandleFunc(string, func(http.ResponseWriter, *http.Request))
}) {
	for _, pattern := range []string{"GET " + AppsPath, "PUT " + AppsPath + "/{name}", "PUT " + AppEnvPath + "/{name}", "PUT " + AppEnvPath + "/{name}/binding", "GET " + AppsPath + "/{name}/instance", "GET " + AppsPath + "/{name}/logs", "POST " + AppsPath + "/{name}/start", "POST " + AppsPath + "/{name}/stop"} {
		mux.HandleFunc(pattern, g.serveProjectApps)
	}
	mux.HandleFunc("GET "+network.AppEnvironmentPath, g.serveAppEnvironment)
}

func (g *Service) serveProjectApps(w http.ResponseWriter, r *http.Request) {
	ctx := r.Context()
	allowed, err := g.host.IsOwner(ctx)
	actor, _ := session.ActorFrom(ctx)
	if err != nil {
		appFailure(w, r, 500, "Cannot verify app access")
		return
	}
	if !allowed || actor.Incarnation == "" {
		appFailure(w, r, 404, "Project apps unavailable")
		return
	}
	name := r.PathValue("name")
	envRoute := strings.HasPrefix(r.URL.Path, AppEnvPath+"/")
	if envRoute && !manifest.ValidAppEnvName(name) || !envRoute && name != "" && !manifest.ValidAppName(name) {
		appFailure(w, r, 400, "Invalid name")
		return
	}
	input := appRequest{Directory: r.URL.Query().Get("directory")}
	if r.Method != http.MethodGet && !network.ReadJSON(w, r, &input) {
		obs.From(ctx).Fail(errors.New("invalid project app request"))
		return
	}
	instanceOnly := name != "" && (r.Method == http.MethodGet || strings.HasSuffix(r.URL.Path, "/stop"))
	project, err := g.resolveAppProject(ctx, input.Directory)
	if err != nil && instanceOnly && filepath.IsAbs(input.Directory) {
		project.checkout = filepath.Clean(input.Directory)
	} else if err != nil {
		appFailure(w, r, 400, err.Error())
		return
	} else if !instanceOnly && (g.host.IsMCP(ctx) || actor.Agent != "" || actor.Kind == "peer" && !actor.ForwardedBrowser) && !g.knownAppCheckout(ctx, actor, project.checkout, input.Directory) {
		appFailure(w, r, 404, "Checkout is not known on this machine")
		return
	}
	node, err := g.host.NodeID(ctx)
	if err != nil {
		appFailure(w, r, 500, "Cannot read app node")
		return
	}
	if !instanceOnly {
		if g.library != nil {
			if err := g.promoteLocalPack(ctx, project.key, project.checkout); err != nil {
				appFailure(w, r, 409, "Cannot update project identity")
				return
			}
		}
		if err := g.readAppConfig(ctx, &project); err != nil {
			appFailure(w, r, 400, err.Error())
			return
		}
	}
	if name == "" {
		g.listProjectApps(w, r, project, node, actor)
		return
	}
	switch {
	case envRoute && strings.HasSuffix(r.URL.Path, "/binding"):
		if g.host.IsMCP(ctx) || actor.Agent != "" {
			appFailure(w, r, 404, "Vault binding unavailable")
			return
		}
		g.bindAppEnv(w, r, project, actor, name, input.Credential)
	case envRoute:
		var entry *manifest.AppEnv
		if !decodeAppField(input.Entry, &entry) {
			appFailure(w, r, 400, "Invalid environment entry")
			return
		}
		if err := g.editAppProject(ctx, project, func(c *manifest.AppConfig) {
			if entry == nil {
				delete(c.Env, name)
			} else {
				c.Env[name] = *entry
			}
		}); err != nil {
			appFailure(w, r, 409, err.Error())
			return
		}
		if entry == nil {
			network.WriteJSON(w, appEnvView{Name: name, Removed: true})
			return
		}
		view := appEnvView{Name: name, Secret: entry.Secret, Optional: entry.Optional}
		if entry.Secret {
			bindings, err := g.store.ProjectAppBindings(ctx, project.key, actor.Incarnation)
			if err != nil {
				appFailure(w, r, 500, "Cannot read Vault binding")
				return
			}
			view.Bound = g.appSecretBound(ctx, actor.User, bindings[name], name)
			if !view.Bound {
				view.Next = "The owner adds an env connection providing " + name + " in Settings → Vault; it is used here automatically when it is the only one providing " + name + ", otherwise they bind one in the project Environment section."
			}
		}
		network.WriteJSON(w, view)
	case r.Method == http.MethodPut:
		var spec *manifest.AppSpec
		if !decodeAppField(input.App, &spec) {
			appFailure(w, r, 400, "Invalid app definition")
			return
		}
		if spec != nil {
			if _, ok := g.appGitIdentity(w, r, actor.User, spec.GitIdentity); !ok {
				return
			}
		}
		if err := g.editAppProject(ctx, project, func(c *manifest.AppConfig) {
			if spec == nil {
				delete(c.Apps, name)
			} else {
				c.Apps[name] = *spec
			}
		}); err != nil {
			appFailure(w, r, 409, err.Error())
			return
		}
		network.WriteJSON(w, map[string]any{"name": name, "saved": spec != nil})
	case strings.HasSuffix(r.URL.Path, "/start"):
		g.startProjectApp(w, r, project, node, actor, name, input)
	default:
		g.serveAppInstance(w, r, project, node, actor, name)
	}
}

func decodeAppField(raw json.RawMessage, out any) bool {
	decoder := json.NewDecoder(bytes.NewReader(raw))
	decoder.DisallowUnknownFields()
	return decoder.Decode(out) == nil
}

func (g *Service) resolveAppProject(ctx context.Context, directory string) (appProject, error) {
	if !filepath.IsAbs(directory) || len(directory) > 4096 {
		return appProject{}, errors.New("An absolute checkout path is required")
	}
	directory, err := filepath.EvalSymlinks(directory)
	if err != nil {
		return appProject{}, errors.New("Checkout unavailable")
	}
	info, err := os.Stat(directory)
	if err != nil || !info.IsDir() {
		return appProject{}, errors.New("Checkout unavailable")
	}
	key, checkout, repo, err := PackIdentity(ctx, g.store, directory)
	if err != nil || key == "" {
		return appProject{}, errors.New("Cannot identify project")
	}
	if checkout == "" {
		checkout = directory
	} else {
		_, repo = paths.CheckoutDefinition(checkout)
	}
	folderID, err := network.FolderIdentity(checkout)
	if err != nil {
		return appProject{}, errors.New("Cannot verify app checkout")
	}
	return appProject{key: key, checkout: checkout, repo: repo, source: "folded", folderID: folderID}, nil
}

func (g *Service) loadAppProject(ctx context.Context, directory string) (appProject, error) {
	p, err := g.resolveAppProject(ctx, directory)
	if err != nil {
		return p, err
	}
	err = g.readAppConfig(ctx, &p)
	return p, err
}

func (g *Service) readAppConfig(ctx context.Context, p *appProject) error {
	if p.repo != "" && paths.IsRegularFile(paths.ManifestPath(p.repo)) {
		definition, err := manifest.Load(p.repo)
		if err != nil || definition == nil {
			return errors.New("Invalid project app manifest")
		}
		p.source, p.config = "repo", definition.AppConfig
	} else {
		row, err := g.store.ProjectPack(ctx, p.key)
		if err != nil {
			return errors.New("Cannot read project pack")
		}
		if row.Location == "repo" {
			p.source = "snapshot"
		}
		p.config, err = g.store.ProjectAppConfig(ctx, p.key)
		if err != nil || p.config.Validate() != nil {
			return errors.New("Invalid stored app configuration")
		}
	}
	return nil
}

func (g *Service) editAppProject(ctx context.Context, p appProject, change func(*manifest.AppConfig)) error {
	root := paths.FoldedPackRoot(g.home, p.key)
	if err := paths.EnsurePrivateDirectory(root); err != nil {
		return errors.New("Cannot lock project app settings")
	}
	held, release, err := packSync.LockDefinition(ctx, root)
	if err != nil {
		return errors.New("Cannot lock project app settings")
	}
	defer release()
	held, unlock, err := packSync.LockDefinition(held, p.checkout)
	if err != nil {
		return errors.New("Cannot lock checkout app settings")
	}
	defer unlock()
	current, err := g.loadAppProject(held, p.checkout)
	if err != nil {
		return err
	}
	if current.key != p.key || !network.SameFolder(current.folderID, p.folderID) {
		return errors.New("App checkout changed")
	}
	if current.source == "snapshot" {
		return errors.New("This branch has no pack files to edit")
	}
	if current.source == "folded" {
		return g.store.EditProjectAppConfig(held, current.key, func(c *manifest.AppConfig) error { change(c); return c.Validate() })
	}
	_, releaseRepo, err := packSync.LockDefinition(held, current.repo)
	if err != nil {
		return err
	}
	defer releaseRepo()
	config := current.config
	if config.Apps == nil {
		config.Apps = map[string]manifest.AppSpec{}
	}
	change(&config)
	if err := config.Validate(); err != nil {
		return err
	}
	if err := manifest.ReplaceAppConfig(current.repo, config); err != nil {
		return errors.New("Cannot update project app manifest")
	}
	g.host.AppConfigChanged()
	return nil
}

func (g *Service) listProjectApps(w http.ResponseWriter, r *http.Request, p appProject, node string, actor session.Actor) {
	ctx := r.Context()
	instances, err := g.store.AppInstances(ctx, p.key, node, actor.Incarnation)
	if err != nil {
		appFailure(w, r, 500, "Cannot list app instances")
		return
	}
	bindings, err := g.store.ProjectAppBindings(ctx, p.key, actor.Incarnation)
	if err != nil {
		appFailure(w, r, 500, "Cannot list app bindings")
		return
	}
	table := make(map[string]*appView)
	for name, spec := range p.config.Apps {
		table[name] = &appView{AppSpec: &spec, Name: name, Instances: []appCopy{}}
	}
	host := ""
	if !p.offline {
		host = appHost(r)
	}
	branches := make(map[string]string)
	for _, a := range instances {
		if table[a.Name] == nil {
			table[a.Name] = &appView{Name: a.Name}
		}
		branch, ok := branches[a.Directory]
		if !ok {
			if !p.offline {
				branch, _ = network.GitLine(ctx, a.Directory, "rev-parse", "--abbrev-ref", "HEAD")
			}
			if branch == "" || branch == "HEAD" {
				branch = filepath.Base(a.Directory)
			}
			branches[a.Directory] = branch
		}
		if p.offline {
			a.RunID = ""
		}
		copy := appCopy{AppInstance: a, URL: appURL(host, a), Branch: branch, Own: a.Directory == p.checkout}
		entry := table[a.Name]
		entry.Instances = append(entry.Instances, copy)
		if copy.Own {
			entry.Instance = &copy
		}
	}
	apps := make([]appView, 0, len(table))
	for _, entry := range table {
		apps = append(apps, *entry)
	}
	slices.SortFunc(apps, func(a, b appView) int { return strings.Compare(a.Name, b.Name) })
	env := make([]appEnvView, 0, len(p.config.Env))
	for name, entry := range p.config.Env {
		view := appEnvView{Name: name, Secret: entry.Secret, Optional: entry.Optional}
		if entry.Secret {
			view.Bound = g.appSecretBound(ctx, actor.User, bindings[name], name)
		} else if !g.host.IsMCP(ctx) && actor.Agent == "" {
			view.Value = entry.Value
		}
		env = append(env, view)
	}
	slices.SortFunc(env, func(a, b appEnvView) int { return strings.Compare(a.Name, b.Name) })
	network.WriteJSON(w, map[string]any{"project_key": p.key, "source": p.source, "apps": apps, "env": env})
}

func appHost(r *http.Request) string {
	host, _, err := net.SplitHostPort(r.Host)
	if err != nil {
		host = r.Host
	}
	address := net.ParseIP(strings.Trim(host, "[]"))
	if actor, _ := session.ActorFrom(r.Context()); actor.Kind == "peer" || (host != "" && host != "localhost" && (address == nil || !address.IsLoopback())) {
		if status, err := mesh.Snapshot(r.Context()); err == nil {
			if host, _, err := net.SplitHostPort(mesh.Address(status.Self)); err == nil {
				return host
			}
		}
		return ""
	}
	return "localhost"
}

func appURL(host string, a state.AppInstance) string {
	if host == "" || a.State != "running" || a.Port == 0 {
		return ""
	}
	return "http://" + net.JoinHostPort(host, strconv.Itoa(a.Port)) + a.URLPath
}

func (g *Service) appSecretBound(ctx context.Context, account, id, name string) bool {
	_, ok := g.host.AppSecret(ctx, account, id, name)
	return ok
}

func (g *Service) bindAppEnv(w http.ResponseWriter, r *http.Request, p appProject, actor session.Actor, name string, raw json.RawMessage) {
	var credential *string
	if !decodeAppField(raw, &credential) || !p.config.Env[name].Secret {
		appFailure(w, r, 400, "Declare this Vault variable first")
		return
	}
	if credential != nil && !g.appSecretBound(r.Context(), actor.User, *credential, name) {
		appFailure(w, r, 404, "Vault connection does not contain this variable")
		return
	}
	if err := g.store.BindProjectAppSecret(r.Context(), p.key, actor.Incarnation, name, credential); err != nil {
		appFailure(w, r, 500, "Cannot save app binding")
		return
	}
	network.WriteJSON(w, appEnvView{Name: name, Secret: true, Bound: credential != nil})
}

var ErrAppGitIdentity = errors.New("Choose a connected GitHub identity from this account using list_secrets or Settings → Vault")

func (g *Service) appGitIdentity(w http.ResponseWriter, r *http.Request, account, id string) (state.GitIdentityDelivery, bool) {
	if id == "" {
		return state.GitIdentityDelivery{}, true
	}
	identity, err := g.host.AppGitIdentity(r.Context(), account, id)
	if errors.Is(err, ErrAppGitIdentity) {
		appFailure(w, r, 409, ErrAppGitIdentity.Error())
	} else if err != nil {
		appFailure(w, r, 500, "Cannot resolve app Vault bindings")
	}
	return identity, err == nil
}

func (g *Service) appSecrets(ctx context.Context, p appProject, account, accountID string, hasGitIdentity bool) (native.MCPEnvironment, []string, error) {
	values := native.NewMCPEnvironment(make(map[string]string))
	bindings, err := g.store.ProjectAppBindings(ctx, p.key, accountID)
	if err != nil {
		return native.MCPEnvironment{}, nil, err
	}
	var missing []string
	for name, entry := range p.config.Env {
		if !entry.Secret || hasGitIdentity && (name == "GH_TOKEN" || name == "GITHUB_TOKEN") {
			continue
		}
		if value, ok := g.host.AppSecret(ctx, account, bindings[name], name); ok {
			values.Add(value, nil, true)
		} else if !entry.Optional {
			missing = append(missing, name)
		}
	}
	slices.Sort(missing)
	return values, missing, nil
}

func (g *Service) serveAppEnvironment(w http.ResponseWriter, r *http.Request) {
	ctx := r.Context()
	run := r.PathValue("run")
	record, err := network.ReadAppWorker(g.home, run)
	if err != nil || subtle.ConstantTimeCompare([]byte(record.Secret), []byte(r.Header.Get("Idempotency-Key"))) != 1 || r.URL.Query().Has("node") {
		appFailure(w, r, 404, "App run unavailable")
		return
	}
	a, err := g.store.LocalAppRun(ctx, run)
	if err != nil || (a.State != "preparing" && a.State != "starting") {
		appFailure(w, r, 404, "App run unavailable")
		return
	}
	var account string
	if err := g.store.Reader.QueryRowContext(ctx, "SELECT email FROM users WHERE incarnation=? AND role='owner' AND disabled=0", a.AccountID).Scan(&account); err != nil {
		appFailure(w, r, 404, "App run owner unavailable")
		return
	}
	project, err := g.loadAppProject(ctx, a.Directory)
	if err != nil || project.key != a.ProjectKey {
		appFailure(w, r, 409, "App project changed")
		return
	}
	gitID := project.config.Apps[a.Name].GitIdentity
	if gitID != r.URL.Query().Get("git_identity") {
		appFailure(w, r, 409, "App Git identity changed. Start the app again")
		return
	}
	identity, ok := g.appGitIdentity(w, r, account, gitID)
	if !ok {
		return
	}
	values, missing, err := g.appSecrets(ctx, project, account, a.AccountID, gitID != "")
	if err != nil || len(missing) != 0 {
		appFailure(w, r, 409, "App Vault environment unavailable")
		return
	}
	if gitID != "" {
		gitEnv, err := identity.Material.PrepareAppEnvironment(g.home, identity.ID, identity.Name, identity.Email)
		if err != nil {
			appFailure(w, r, 500, "Cannot prepare the app Git identity")
			return
		}
		values.Add(gitEnv, nil, true)
	}
	w.Header().Set("Cache-Control", "no-store")
	network.WriteJSON(w, values)
}

func (g *Service) startProjectApp(w http.ResponseWriter, r *http.Request, p appProject, node string, actor session.Actor, name string, in appRequest) {
	ctx := r.Context()
	g.host.AppLifecycle.Lock()
	defer g.host.AppLifecycle.Unlock()
	a, err := g.store.AppInstance(ctx, node, p.checkout, name)
	if err != nil && !errors.Is(err, sql.ErrNoRows) {
		appFailure(w, r, 500, "Cannot read app instance")
		return
	}
	if a.Active() && a.AccountID != actor.Incarnation {
		appFailure(w, r, 409, "Another account owns this running app")
		return
	}
	if len(in.RequestID) > 128 {
		appFailure(w, r, 400, "Invalid app request ID")
		return
	}
	if in.RequestID != "" && a.RunID != "" && a.AccountID == actor.Incarnation {
		previous, restart, err := g.store.AppStartRequest(ctx, a)
		if err != nil {
			appFailure(w, r, 500, "Cannot read app request")
			return
		}
		if previous == in.RequestID {
			if restart != in.Restart {
				appFailure(w, r, 409, "App request ID is already in use")
				return
			}
			writeAppStart(w, r, a)
			return
		}
	}
	if a.Active() && !in.Restart {
		writeAppStart(w, r, a)
		return
	}
	if p.source == "snapshot" {
		appFailure(w, r, 409, "This branch has no pack files to run")
		return
	}
	spec, ok := p.config.Apps[name]
	if !ok {
		appFailure(w, r, 404, "App definition not found")
		return
	}
	if _, ok := g.appGitIdentity(w, r, actor.User, spec.GitIdentity); !ok {
		return
	}
	_, missing, err := g.appSecrets(ctx, p, actor.User, actor.Incarnation, spec.GitIdentity != "")
	if err != nil {
		appFailure(w, r, 500, "Cannot resolve app Vault bindings")
		return
	}
	if len(missing) != 0 {
		appFailure(w, r, 409, "Bind required Vault variables in the project Environment section: "+strings.Join(missing, ", "))
		return
	}
	worktree := ""
	if linkedAppCheckout(ctx, p.checkout) {
		worktree = filepath.Base(p.checkout)
	}
	launch := network.AppLaunch{RunID: network.NewSessionID(), Checkout: p.checkout, FolderID: p.folderID, Spec: spec, Worktree: worktree, SkipPrepare: in.Restart, Plain: make(map[string]string), Secrets: make(map[string]bool)}
	if _, err := launch.CheckFolders(); err != nil {
		appFailure(w, r, 400, err.Error())
		return
	}
	for key, entry := range p.config.Env {
		if entry.Secret {
			launch.Secrets[key] = entry.Optional
		} else {
			launch.Plain[key] = *entry.Value
		}
	}
	if spec.GitIdentity != "" {
		launch.Secrets["GH_TOKEN"], launch.Secrets["GITHUB_TOKEN"] = false, false
	}
	if a.Active() {
		if err := g.stopProjectApp(ctx, a); err != nil {
			appFailure(w, r, 409, "App did not stop")
			return
		}
	}
	if a.RunID != "" && network.ValidSessionID(a.RunID) {
		if err := network.RecoverAppProcess(filepath.Join(g.home, "network", "apps", a.RunID, "child.json")); err != nil {
			appFailure(w, r, 409, "Cannot verify the previous app process group")
			return
		}
	}
	path := spec.URLPath
	if path == "" {
		path = "/"
	}
	now := time.Now().UnixMilli()
	a = state.AppInstance{NodeID: node, Directory: p.checkout, Name: name, ProjectKey: p.key, RunID: launch.RunID, AccountID: actor.Incarnation, State: "preparing", URLPath: path, StartedAt: now, UpdatedAt: now, TraceID: obs.ParseTraceParent(obs.TraceParent(ctx)).ID}
	if in.Restart || len(spec.Prepare) == 0 {
		a.State = "starting"
	}
	ok, err = g.store.ClaimApp(ctx, a, in.RequestID, in.Restart)
	if err != nil || !ok {
		appFailure(w, r, 409, "Another app action is in progress")
		return
	}
	exe, err := os.Executable()
	if err == nil {
		launchCtx, cancel := context.WithTimeout(context.WithoutCancel(ctx), 10*time.Second)
		defer cancel()
		_, err = network.StartWorker(launchCtx, g.home, exe, network.WorkerLaunch{Transport: "app", App: &launch})
	}
	if err != nil {
		_ = g.store.SetAppPhase(context.WithoutCancel(ctx), a.RunID, "failed", "worker_start", nil)
		appFailure(w, r, 503, "App worker did not start")
		return
	}
	if current, err := g.store.LocalAppRun(ctx, a.RunID); err == nil {
		a = current
	}
	writeAppStart(w, r, a)
}

func writeAppStart(w http.ResponseWriter, r *http.Request, a state.AppInstance) {
	w.Header().Set("Content-Type", "application/json")
	status := http.StatusAccepted
	switch {
	case a.ErrorCode == "port_busy":
		status = http.StatusConflict
	case a.State == "running":
		status = http.StatusOK
	}
	w.WriteHeader(status)
	network.WriteJSON(w, appCopy{AppInstance: a, URL: appURL(appHost(r), a)})
}

func (g *Service) serveAppInstance(w http.ResponseWriter, r *http.Request, p appProject, node string, actor session.Actor, name string) {
	ctx := r.Context()
	stop := r.Method == http.MethodPost
	if stop {
		g.host.AppLifecycle.Lock()
		defer g.host.AppLifecycle.Unlock()
	}
	a, err := g.store.AppInstance(ctx, node, p.checkout, name)
	if errors.Is(err, sql.ErrNoRows) || err == nil && a.AccountID != actor.Incarnation {
		network.WriteJSON(w, map[string]string{"state": "never_started"})
		return
	}
	if err != nil {
		appFailure(w, r, 500, "Cannot read app instance")
		return
	}
	if run := r.URL.Query().Get("run_id"); run != "" && run != a.RunID {
		appFailure(w, r, 409, "App run has been superseded")
		return
	}
	switch {
	case stop:
		if err := g.stopProjectApp(ctx, a); err != nil {
			appFailure(w, r, 409, "App did not stop")
			return
		}
		network.WriteJSON(w, map[string]string{"run_id": a.RunID, "state": "stopped"})
	case strings.HasSuffix(r.URL.Path, "/logs"):
		g.serveProjectAppLogs(w, r, a)
	default:
		copy := appCopy{AppInstance: a, URL: appURL(appHost(r), a)}
		if a.State == "failed" {
			copy.ListeningPorts = network.ReadAppListeningPorts(g.home, a.RunID)
		}
		network.WriteJSON(w, copy)
	}
}

func (g *Service) stopProjectApp(ctx context.Context, a state.AppInstance) error {
	if !a.Active() {
		return nil
	}
	record, err := g.appWorker(ctx, a.RunID)
	if err != nil {
		return g.recoverAppRun(ctx, a.RunID)
	}
	if err := g.store.SetAppPhase(ctx, a.RunID, "stopping", "", nil); err != nil {
		return err
	}
	result, err := network.LocalRequest(ctx, record, http.MethodPost, "/stop", "", 15*time.Second)
	if err != nil {
		return err
	}
	defer result.Body.Close()
	if result.StatusCode != http.StatusNoContent {
		return errors.New("app worker rejected stop")
	}
	return nil
}

func (g *Service) serveProjectAppLogs(w http.ResponseWriter, r *http.Request, a state.AppInstance) {
	follow := r.URL.Query().Get("follow") == "1"
	limit, _ := strconv.Atoi(r.URL.Query().Get("max_bytes"))
	if limit <= 0 || limit > network.AppLogReadLimit {
		limit = network.AppLogReadLimit
	}
	if a.Active() {
		if record, err := network.ReadAppWorker(g.home, a.RunID); err == nil {
			timeout := 5 * time.Second
			if follow {
				timeout = 0
			}
			path := fmt.Sprintf("/logs?max_bytes=%d&follow=%t", limit, follow)
			if follow {
				path = fmt.Sprintf("/logs?max_bytes=%d&follow=1", limit)
			}
			response, err := network.LocalRequest(r.Context(), record, http.MethodGet, path, "", timeout)
			if err == nil {
				defer response.Body.Close()
				if response.StatusCode == http.StatusOK {
					if follow {
						w.Header().Set("Content-Type", "text/event-stream")
						w.Header().Set("Cache-Control", "no-store")
						controller := http.NewResponseController(w)
						if controller.Flush() != nil {
							return
						}
						buf := make([]byte, 16<<10)
						for {
							n, err := response.Body.Read(buf)
							if n != 0 {
								_ = controller.SetWriteDeadline(time.Now().Add(5 * time.Second))
								if _, e := w.Write(buf[:n]); e != nil || controller.Flush() != nil {
									return
								}
								_ = controller.SetWriteDeadline(time.Time{})
							}
							if err != nil {
								return
							}
						}
					}
					var tail network.AppLogTail
					if json.NewDecoder(io.LimitReader(response.Body, 512<<10)).Decode(&tail) == nil {
						tail.RunID = a.RunID
						network.WriteJSON(w, tail)
						return
					}
				}
			}
		}
	}
	tail, err := network.ReadAppLog(g.home, a.RunID, limit)
	if err != nil {
		appFailure(w, r, 500, "Cannot read app logs")
		return
	}
	if follow {
		network.ServeCompletedAppLog(w, r, tail)
		return
	}
	network.WriteJSON(w, tail)
}

func appFailure(w http.ResponseWriter, r *http.Request, status int, message string) {
	obs.From(r.Context()).Fail(errors.New(message))
	w.Header().Set("Content-Type", "application/json")
	w.WriteHeader(status)
	network.WriteJSON(w, map[string]string{"error": message, "trace_id": obs.ParseTraceParent(obs.TraceParent(r.Context())).ID})
}

func (g *Service) StopAppsIn(ctx context.Context, root string) error {
	if real, err := filepath.EvalSymlinks(root); err == nil {
		root = real
	}
	rows, err := g.store.ActiveLocalApps(ctx)
	if err != nil {
		return err
	}
	for _, a := range rows {
		if a.Directory == root {
			if err := g.stopProjectApp(ctx, a); err != nil {
				return errors.New("Stop the app before removing its worktree")
			}
		}
	}
	return nil
}

func (g *Service) knownAppCheckout(ctx context.Context, actor session.Actor, checkout, directory string) bool {
	if actor.Chat != "" {
		if chat, err := session.StoredSession(ctx, g.store.Reader, actor.Chat); err == nil {
			if from, err := filepath.EvalSymlinks(chat.Directory); err == nil {
				root, _ := paths.CheckoutDefinition(from)
				if from == checkout || root == checkout {
					return true
				}
				git, _ := paths.LookPathForBackground("git")
				if common := network.ProjectCommonDir(ctx, git, from); common != "" && common == network.ProjectCommonDir(ctx, git, checkout) {
					return true
				}
			}
		}
	}
	if g.host.KnownDirectory(ctx, directory) || g.host.KnownDirectory(ctx, checkout) || g.host.KnownWorktree(ctx, checkout) {
		return true
	}
	// A recent chat may have started below this checkout's Git root.
	recent, err := network.RecentIn(ctx, g.store.Reader)
	if err != nil {
		obs.From(ctx).Fail(err)
		return false
	}
	for _, folder := range recent {
		if !g.host.WithinCheckout(checkout, folder.Directory) || !g.host.KnownDirectory(ctx, folder.Directory) {
			continue
		}
		root, _ := paths.CheckoutDefinition(folder.Directory)
		if root == checkout {
			return true
		}
	}
	return false
}

func (g *Service) ServeOfflineApps(w http.ResponseWriter, r *http.Request, node string) bool {
	if r.Method != http.MethodGet || r.URL.Path != AppsPath || g.host.IsMCP(r.Context()) {
		return false
	}
	ctx := r.Context()
	actor, _ := session.ActorFrom(ctx)
	if allowed, err := g.host.IsOwner(ctx); err != nil || !allowed || actor.Incarnation == "" {
		return false
	}
	directory := r.URL.Query().Get("directory")
	if directory == "" {
		return false
	}
	var key string
	err := g.store.Reader.QueryRowContext(ctx, "SELECT project_key FROM app_instances WHERE node_id=? AND directory=? AND account_id=? LIMIT 1", node, directory, actor.Incarnation).Scan(&key)
	if errors.Is(err, sql.ErrNoRows) {
		err = g.store.Reader.QueryRowContext(ctx, "SELECT project_key FROM sessions WHERE node_id=? AND directory=? AND project_key<>'' ORDER BY last_used DESC LIMIT 1", node, directory).Scan(&key)
	}
	if err != nil && !errors.Is(err, sql.ErrNoRows) {
		obs.From(ctx).Fail(err)
	}
	if key == "" {
		return false
	}
	config, err := g.store.ProjectAppConfig(ctx, key)
	if err != nil {
		obs.From(ctx).Fail(err)
		return false
	}
	w.Header().Set("Cache-Control", "no-store")
	g.listProjectApps(w, r, appProject{key: key, checkout: directory, source: "snapshot", offline: true, config: config}, node, actor)
	return true
}

// AgentEnvironment reads the declared Vault environment for an account's chat.
func (g *Service) AgentEnvironment(ctx context.Context, info session.SessionInfo) (native.MCPEnvironment, error) {
	project, err := g.loadAppProject(ctx, info.Directory)
	if err != nil {
		return native.MCPEnvironment{}, nil
	}
	values, _, err := g.appSecrets(ctx, project, info.StartedBy.User, info.StartedBy.Incarnation, false)
	return values, err
}

func linkedAppCheckout(ctx context.Context, checkout string) bool {
	entries, err := network.ListWorktrees(ctx, checkout)
	return err == nil && len(entries) > 0 && filepath.Clean(entries[0].Path) != checkout
}
