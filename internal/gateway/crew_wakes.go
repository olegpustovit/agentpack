package gateway

import (
	"context"
	"errors"
	"path/filepath"
	"slices"
	"strings"

	"github.com/olegpustovit/agentpack/internal/gateway/crew"
	"github.com/olegpustovit/agentpack/internal/native"
	"github.com/olegpustovit/agentpack/internal/state"
)

func (g *Gateway) crewWakeScheduler() *crew.WakeScheduler {
	wakes := &crew.WakeScheduler{Store: g.store, Clock: g.wallNow, HTTPClient: gitHubHTTPClient, GitHubURL: g.gitHubBaseURL(), GitHubToken: g.crewWakeGitHubToken, CaughtUp: g.CrewCaughtUp}
	if g.mcp != nil {
		wakes.OnClaim = g.mcp.WakeTellPosts
	}
	return wakes
}

func (g *Gateway) crewWakeGitHubToken(ctx context.Context, incarnation string, spec state.CrewWakeSchedule) (native.GitHubToken, error) {
	var email string
	if err := g.store.Reader.QueryRowContext(ctx, "SELECT email FROM users WHERE incarnation=? AND disabled=0", incarnation).Scan(&email); err != nil {
		return native.GitHubToken{}, err
	}
	var directory, node string
	// A project may have no checkout on the thread owner. Match folder bindings using account-owned
	// session metadata, preferring a local checkout, and repo bindings using its canonical key.
	err := g.store.Reader.QueryRowContext(ctx, `SELECT CASE WHEN worktree_of<>'' THEN worktree_of ELSE directory END,node_id
 FROM sessions WHERE owner_email=? AND CASE WHEN json_valid(started_by) THEN json_extract(started_by,'$.incarnation') END=?
 AND project_key=? AND transport<>'shell' ORDER BY node_id=`+state.LocalNodeSQL+` DESC,last_used DESC,id LIMIT 1`, email, incarnation, spec.ProjectKey).Scan(&directory, &node)
	if err != nil {
		return native.GitHubToken{}, err
	}
	creds := g.store.Credentials()
	bindings, err := creds.GitIdentityBindings(ctx, email)
	if err != nil {
		return native.GitHubToken{}, err
	}
	// The canonical project key folds GitHub names, while existing binding targets preserve case.
	bindings = slices.Clone(bindings)
	for i := range bindings {
		if bindings[i].Scope != "folder" {
			bindings[i].Target = strings.ToLower(bindings[i].Target)
		}
	}
	binding := gitIdentityBinding(bindings, filepath.Clean(directory), node, strings.ToLower(spec.ProjectKey))
	id := binding.IdentityID
	if binding.Scope == "" {
		id, err = creds.GitIdentityDefault(ctx, email)
		if err != nil {
			return native.GitHubToken{}, err
		}
	}
	if id == "" {
		return native.GitHubToken{}, errors.New("project Git identity unavailable")
	}
	identity, err := g.gitHubIdentityFor(ctx, email, id)
	return identity.Material.Token, err
}
