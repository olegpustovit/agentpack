package gateway

import (
	"database/sql"
	"errors"
	"net/http"
	"strings"

	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state"
)

// ParseGitIdentityRemoteBinding parses host/owner/repo and host/owner/* as binding targets.
func ParseGitIdentityRemoteBinding(spec string) (scope, target string) {
	host, path, _ := strings.Cut(spec, "/")
	owner, repo, _ := strings.Cut(path, "/")
	if !gitRemotePart.MatchString(host) || host == "." || host == ".." ||
		!gitRemotePart.MatchString(owner) || owner == "." || owner == ".." {
		return "", ""
	}
	if repo == "*" {
		return "owner", strings.ToLower(host) + "/" + owner
	}
	if !gitRemotePart.MatchString(repo) {
		return "", ""
	}
	if target := gitRemoteKey("git@" + host + ":" + path); target != "" {
		return "repo", target
	}
	return "", ""
}

func (g *Gateway) registerGitIdentityTargetBindings(mux routeRegistrar) {
	mux.HandleFunc("PUT /api/git-identity-bindings/target", gitIdentityRoute(g.changeGitIdentityTargetBinding))
	mux.HandleFunc("DELETE /api/git-identity-bindings/target", gitIdentityRoute(g.changeGitIdentityTargetBinding))
}

func (g *Gateway) changeGitIdentityTargetBinding(w http.ResponseWriter, r *http.Request, account string) {
	ctx := r.Context()
	reject := func(message string) {
		err := gitIdentityInputError(message)
		obs.From(ctx).Fail(err)
		gitIdentityFailure(w, r, err)
	}
	var input struct {
		Scope    string  `json:"scope"`
		Target   string  `json:"target"`
		Identity *string `json:"identity,omitempty"`
	}
	if !network.ReadJSON(w, r, &input) {
		obs.From(ctx).Fail(gitIdentityInputError("invalid binding request"))
		return
	}
	var binding state.GitIdentityBinding
	binding.Scope = input.Scope
	switch input.Scope {
	case "folder":
		if !validGitIdentityPath(input.Target) {
			reject("an absolute folder path is required")
			return
		}
		node, err := g.nodeID(ctx)
		if err != nil {
			gitIdentityFailure(w, r, err)
			return
		}
		binding.NodeID = node
		binding.Target = g.gitIdentityProject(ctx, session.SessionInfo{Directory: input.Target})
	case "owner", "repo":
		spec := input.Target
		if input.Scope == "owner" {
			spec += "/*"
		}
		scope, target := ParseGitIdentityRemoteBinding(spec)
		if scope != input.Scope {
			reject("target must be host/owner for an owner or host/owner/repo for a repository")
			return
		}
		binding.Target = target
	default:
		reject("scope must be folder, repo or owner")
		return
	}

	creds := g.store.Credentials()
	var err error
	if r.Method == http.MethodDelete {
		err = creds.DeleteGitIdentityBinding(ctx, account, binding)
	} else {
		if input.Identity == nil {
			reject("identity is required")
			return
		}
		binding.IdentityID = *input.Identity
		err = creds.SetGitIdentityBinding(ctx, account, binding, nil)
	}
	if errors.Is(err, sql.ErrNoRows) {
		obs.From(ctx).Fail(err)
	}
	writeGitIdentityMutation(w, r, err)
}
