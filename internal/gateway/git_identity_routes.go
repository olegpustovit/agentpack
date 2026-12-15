package gateway

import (
	"database/sql"
	"errors"
	"net/http"
	"path/filepath"
	"slices"
	"strings"

	"github.com/olegpustovit/agentpack/internal/native"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state"
)

// GitIdentityInfo is the public representation of a Vault identity.
type GitIdentityInfo struct {
	ID               string                 `json:"id"`
	Label            string                 `json:"label"`
	Name             string                 `json:"name"`
	Email            string                 `json:"email"`
	Uses             int                    `json:"uses"`
	GitHub           *gitIdentityGitHubInfo `json:"github,omitempty"`
	GitHubSSHAliases []string               `json:"github_ssh_aliases,omitempty"`
	Key              *gitIdentityKeyInfo    `json:"key,omitempty"`
}

type gitIdentityGitHubInfo struct {
	Login          string   `json:"login"`
	VerifiedEmails []string `json:"verified_emails"`
	Noreply        string   `json:"noreply"`
	Connected      bool     `json:"connected"`
	Scopes         []string `json:"scopes,omitempty"`
}

type gitIdentityKeyInfo struct {
	Fingerprint string `json:"fingerprint"`
	PublicKey   string `json:"public_key"`
	OnGitHub    bool   `json:"on_github"`
}

func publicGitIdentity(row state.GitIdentity, uses int) GitIdentityInfo {
	info := GitIdentityInfo{ID: row.ID, Label: row.Label, Name: row.Name, Email: row.Email, Uses: uses}
	if row.Secret.GHLogin != "" {
		info.GitHub = &gitIdentityGitHubInfo{
			Login: row.Secret.GHLogin, VerifiedEmails: append([]string{}, row.Secret.GHVerifiedEmails...), Noreply: row.Secret.GHNoreply,
			Connected: row.Connected || row.Secret.GHToken.Valid(), Scopes: row.Secret.GHScopes,
		}
	}
	info.GitHubSSHAliases = row.Secret.GHSSHAliases
	if fingerprint := native.SSHKeyFingerprint(row.Secret.SSHPublic); fingerprint != "" {
		info.Key = &gitIdentityKeyInfo{fingerprint, row.Secret.SSHPublic, row.Secret.KeyOnGitHub}
	}
	return info
}

func (g *Gateway) registerGitIdentities(mux routeRegistrar) {
	mux.HandleFunc("GET /api/git-identities", gitIdentityRoute(g.listGitIdentities))
	mux.HandleFunc("POST /api/git-identities", gitIdentityRoute(g.createGitIdentity))
	mux.HandleFunc("PATCH /api/git-identities/{id}", gitIdentityRoute(g.updateGitIdentity))
	mux.HandleFunc("DELETE /api/git-identities/{id}", gitIdentityRoute(g.deleteGitIdentity))
	mux.HandleFunc("PUT /api/git-identities/default", gitIdentityRoute(g.setGitIdentityDefault))
	mux.HandleFunc("POST /api/git-identities/{id}/key", gitIdentityRoute(g.replaceGitIdentityKey))
	mux.HandleFunc("POST /api/git-identities/github/login", gitIdentityRoute(g.startGitHubLogin))
	mux.HandleFunc("GET /api/git-identities/github/login/{step}", gitIdentityRoute(g.getGitHubLogin))
	mux.HandleFunc("DELETE /api/git-identities/github/login/{step}", gitIdentityRoute(g.deleteGitHubLogin))
	mux.HandleFunc("GET /api/git-identities/github/login/{step}/profile", gitIdentityRoute(g.getGitHubProfile))
	mux.HandleFunc("PUT /api/git-identities/{id}/github", gitIdentityRoute(g.attachGitHubLogin))
	mux.HandleFunc("DELETE /api/git-identities/{id}/github", gitIdentityRoute(g.disconnectGitHubIdentity))
	mux.HandleFunc("PUT /api/git-identities/{id}/github/aliases", gitIdentityRoute(g.setGitHubSSHAliases))
	mux.HandleFunc("POST /api/git-identities/{id}/github/keys", gitIdentityRoute(g.uploadGitIdentityKeys))
	mux.HandleFunc("GET /api/git-identities/scan", gitIdentityRoute(g.scanGitIdentities))
	mux.HandleFunc("GET /api/git-identities/scan/key", gitIdentityRoute(g.serveGitIdentityScanKey))
	mux.HandleFunc("POST /api/git-identities/import", gitIdentityRoute(g.importGitIdentities))
	mux.HandleFunc("GET /api/git-identity", gitIdentityRoute(g.serveGitIdentity))
	mux.HandleFunc("PUT /api/git-identity-bindings", gitIdentityRoute(g.setGitIdentityBinding))
	mux.HandleFunc("DELETE /api/git-identity-bindings", gitIdentityRoute(g.deleteGitIdentityBindings))
	mux.HandleFunc("GET /api/sessions/{id}/git-identity", gitIdentityRoute(g.serveSessionGitIdentity))
}

func gitIdentityRoute(handler func(http.ResponseWriter, *http.Request, string)) http.HandlerFunc {
	return func(w http.ResponseWriter, r *http.Request) {
		_, account, ok := credentialAccount(r)
		if !ok || callerOf(r.Context()) == callerMCP {
			http.Error(w, "an enabled owner account is required for git identities", http.StatusForbidden)
			return
		}
		handler(w, r, account)
	}
}

func gitIdentityFailure(w http.ResponseWriter, r *http.Request, err error) {
	switch {
	case errors.Is(err, errGitIdentityInput), errors.Is(err, native.ErrGitIdentitySSHInput):
		badRequest(w, err.Error())
	case errors.Is(err, errGitIdentityRestartDenied):
		http.Error(w, err.Error(), http.StatusForbidden)
	case errors.Is(err, sql.ErrNoRows), errors.Is(err, session.ErrSessionNotFound):
		http.Error(w, "git identity unavailable", http.StatusNotFound)
	default:
		fail(w, r, err)
	}
}

func writeGitIdentityMutation(w http.ResponseWriter, r *http.Request, err error) {
	if err != nil {
		gitIdentityFailure(w, r, err)
		return
	}
	network.WriteJSON(w, struct{}{})
}

func (g *Gateway) listGitIdentities(w http.ResponseWriter, r *http.Request, account string) {
	ctx, creds := r.Context(), g.store.Credentials()
	rows, err := creds.GitIdentitiesMetadata(ctx, account)
	if err != nil {
		gitIdentityFailure(w, r, err)
		return
	}
	bindings, err := creds.GitIdentityBindings(ctx, account)
	if err != nil {
		gitIdentityFailure(w, r, err)
		return
	}
	id, err := creds.GitIdentityDefault(ctx, account)
	if err != nil {
		gitIdentityFailure(w, r, err)
		return
	}
	uses := make(map[string]int, len(rows))
	for _, binding := range bindings {
		uses[binding.IdentityID]++
	}
	response := struct {
		Default    string                     `json:"default,omitempty"`
		Identities []GitIdentityInfo          `json:"identities"`
		Bindings   []state.GitIdentityBinding `json:"bindings"`
	}{Identities: make([]GitIdentityInfo, 0, len(rows)), Bindings: bindings}
	for _, row := range rows {
		if row.ID == id {
			response.Default = id
		}
		response.Identities = append(response.Identities, publicGitIdentity(row, uses[row.ID]))
	}
	network.WriteJSON(w, response)
}

func (g *Gateway) createGitIdentity(w http.ResponseWriter, r *http.Request, account string) {
	var input GitIdentityInput
	if !network.ReadJSON(w, r, &input) {
		return
	}
	var secret native.GitIdentitySecret
	if input.GitHubLogin != "" {
		login, err := g.completedGitHubLogin(account, input.GitHubLogin)
		if err != nil {
			gitIdentityFailure(w, r, err)
			return
		}
		login.signIn.Attach(&secret)
	}
	identity, err := g.CreateGitIdentity(r.Context(), account, input, secret)
	if err != nil {
		gitIdentityFailure(w, r, err)
		return
	}
	network.WriteJSON(w, identity)
}

func (g *Gateway) updateGitIdentity(w http.ResponseWriter, r *http.Request, account string) {
	var input struct {
		Label *string `json:"label"`
		Name  *string `json:"name"`
		Email *string `json:"email"`
	}
	if !network.ReadJSON(w, r, &input) {
		return
	}
	for _, field := range []*string{input.Label, input.Name, input.Email} {
		if field != nil {
			*field = strings.TrimSpace(*field)
			if !native.ValidGitIdentityText(*field) {
				badRequest(w, "labels, names and emails must fit on one line")
				return
			}
		}
	}
	if input.Email != nil && !native.ValidGitIdentityEmail(*input.Email) {
		badRequest(w, "a valid email is required")
		return
	}
	writeGitIdentityMutation(w, r, g.store.Credentials().UpdateGitIdentity(r.Context(), account, r.PathValue("id"), input.Label, input.Name, input.Email))
}

func (g *Gateway) disconnectGitHubIdentity(w http.ResponseWriter, r *http.Request, account string) {
	id := r.PathValue("id")
	defer g.lockGitIdentityKey(id)()
	writeGitIdentityMutation(w, r, g.updateGitIdentitySecret(r.Context(), account, id, func(secret *native.GitIdentitySecret) error {
		secret.GHToken, secret.GHScopes = native.GitHubToken{}, nil
		return nil
	}))
}

func (g *Gateway) setGitHubSSHAliases(w http.ResponseWriter, r *http.Request, account string) {
	var input struct {
		Aliases []string `json:"aliases"`
	}
	if !network.ReadJSON(w, r, &input) {
		return
	}
	if len(input.Aliases) > 20 {
		badRequest(w, "Git identities support up to 20 SSH aliases")
		return
	}
	for i, alias := range input.Aliases {
		alias = strings.ToLower(strings.TrimSpace(alias))
		if !gitHubSSHAlias.MatchString(alias) {
			badRequest(w, "enter SSH host names such as github-cx2")
			return
		}
		input.Aliases[i] = alias
	}
	slices.Sort(input.Aliases)
	id := r.PathValue("id")
	defer g.lockGitIdentityKey(id)()
	writeGitIdentityMutation(w, r, g.updateGitIdentitySecret(r.Context(), account, id, func(secret *native.GitIdentitySecret) error {
		secret.GHSSHAliases = slices.Compact(input.Aliases)
		return nil
	}))
}

func (g *Gateway) deleteGitIdentity(w http.ResponseWriter, r *http.Request, account string) {
	ctx, id := r.Context(), r.PathValue("id")
	defer g.lockGitIdentityKey(id)()
	creds := g.store.Credentials()
	if r.URL.Query().Get("remove_github_key") == "true" {
		identity, err := creds.GitIdentityForDelivery(ctx, account, id, g.gitIdentityDeliveryReader(account))
		if err == nil {
			err = g.removeGitHubKeys(ctx, identity.ID, identity.Material.Token)
		}
		if err != nil {
			gitIdentityFailure(w, r, err)
			return
		}
	}
	writeGitIdentityMutation(w, r, creds.DeleteGitIdentity(ctx, account, id))
}

func (g *Gateway) setGitIdentityDefault(w http.ResponseWriter, r *http.Request, account string) {
	var input struct {
		ID *string `json:"id"`
	}
	if !network.ReadJSON(w, r, &input) {
		return
	}
	if input.ID == nil {
		badRequest(w, "id is required")
		return
	}
	writeGitIdentityMutation(w, r, g.store.Credentials().SetGitIdentityDefault(r.Context(), account, *input.ID))
}

func (g *Gateway) replaceGitIdentityKey(w http.ResponseWriter, r *http.Request, account string) {
	var input struct {
		Upload bool `json:"upload,omitempty"`
	}
	if !network.ReadJSON(w, r, &input) {
		return
	}
	ctx, id := r.Context(), r.PathValue("id")
	defer g.lockGitIdentityKey(id)()
	if input.Upload {
		identity, err := g.gitCredentials().GitIdentity(ctx, account, id)
		if err == nil && !identity.Secret.GHToken.Present() {
			err = gitIdentityInputError("attach a GitHub login before uploading an SSH key")
		}
		if err != nil {
			gitIdentityFailure(w, r, err)
			return
		}
	}
	err := g.ReplaceGitIdentityKey(ctx, account, id)
	if err == nil && input.Upload {
		err = g.publishGitIdentityKeys(ctx, account, id)
	}
	writeGitIdentityMutation(w, r, err)
}

func validGitIdentityPath(path string) bool {
	return filepath.IsAbs(path) && !strings.ContainsRune(path, 0)
}

func (g *Gateway) serveGitIdentity(w http.ResponseWriter, r *http.Request, account string) {
	query := r.URL.Query()
	info := session.SessionInfo{Directory: query.Get("path")}
	if remote := query.Get("remote"); info.Directory == "" && remote != "" {
		if scope, target := ParseGitIdentityRemoteBinding(remote); scope == "repo" {
			info.ProjectOrigin = target
		} else {
			badRequest(w, "a repository remote is required")
			return
		}
	} else if !validGitIdentityPath(info.Directory) {
		badRequest(w, "an absolute path is required")
		return
	}
	resolved, err := g.ResolveGitIdentity(r.Context(), account, info)
	if err != nil {
		gitIdentityFailure(w, r, err)
		return
	}
	network.WriteJSON(w, resolved)
}

func (g *Gateway) serveSessionGitIdentity(w http.ResponseWriter, r *http.Request, account string) {
	ctx, id := r.Context(), r.PathValue("id")
	info, ok := sessionRow(ctx, id)
	if !ok {
		var err error
		info, err = session.StoredSession(ctx, g.store.Reader, id)
		if err != nil {
			gitIdentityFailure(w, r, err)
			return
		}
	}
	if info.StartedBy == nil || !info.StartedBy.HasAccount() || info.StartedBy.User != account {
		network.WriteJSON(w, ResolvedGitIdentity{Via: "machine"})
		return
	}
	resolved, err := g.ResolveGitIdentity(ctx, account, info)
	if err != nil {
		gitIdentityFailure(w, r, err)
		return
	}
	network.WriteJSON(w, resolved)
}

func (g *Gateway) setGitIdentityBinding(w http.ResponseWriter, r *http.Request, account string) {
	var input struct {
		Path     string  `json:"path"`
		Scope    string  `json:"scope"`
		Identity *string `json:"identity"`
		Replace  bool    `json:"replace,omitempty"`
	}
	if !network.ReadJSON(w, r, &input) {
		return
	}
	if !validGitIdentityPath(input.Path) || input.Identity == nil {
		badRequest(w, "an absolute path and an identity are required")
		return
	}
	ctx, creds := r.Context(), g.store.Credentials()
	node, err := g.nodeID(ctx)
	if err != nil {
		gitIdentityFailure(w, r, err)
		return
	}
	directory := g.gitIdentityProject(ctx, session.SessionInfo{Directory: input.Path})
	remote := ""
	if input.Scope != "folder" || input.Replace {
		remote, err = g.gitIdentityRemote(ctx, account, input.Path)
		if err != nil {
			gitIdentityFailure(w, r, err)
			return
		}
	}
	binding := state.GitIdentityBinding{Scope: input.Scope, IdentityID: *input.Identity}
	switch input.Scope {
	case "folder":
		binding.Target, binding.NodeID = directory, node
	case "repo":
		binding.Target = remote
	case "owner":
		binding.Target = gitRemoteOwner(remote)
	default:
		badRequest(w, "scope must be folder, repo or owner")
		return
	}
	if binding.Target == "" {
		badRequest(w, "the folder has no supported origin remote")
		return
	}
	var previous *state.GitIdentityBinding
	if input.Replace {
		bindings, err := creds.GitIdentityBindings(ctx, account)
		if err != nil {
			gitIdentityFailure(w, r, err)
			return
		}
		if current := gitIdentityBinding(bindings, directory, node, remote); current.Scope != "" {
			previous = &current
		}
	}
	writeGitIdentityMutation(w, r, creds.SetGitIdentityBinding(ctx, account, binding, previous))
}

func (g *Gateway) deleteGitIdentityBindings(w http.ResponseWriter, r *http.Request, account string) {
	var input struct {
		Path string `json:"path"`
	}
	if !network.ReadJSON(w, r, &input) {
		return
	}
	if !validGitIdentityPath(input.Path) {
		badRequest(w, "an absolute path is required")
		return
	}
	ctx := r.Context()
	node, err := g.nodeID(ctx)
	if err != nil {
		gitIdentityFailure(w, r, err)
		return
	}
	directory := g.gitIdentityProject(ctx, session.SessionInfo{Directory: input.Path})
	remote, err := g.gitIdentityRemote(ctx, account, input.Path)
	if err != nil {
		gitIdentityFailure(w, r, err)
		return
	}
	writeGitIdentityMutation(w, r, g.store.Credentials().DeleteGitIdentityBindings(ctx, account, directory, node, remote))
}
