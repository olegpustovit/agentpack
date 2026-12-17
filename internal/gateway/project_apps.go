package gateway

import (
	"context"
	"errors"
	"net/http"

	"github.com/olegpustovit/agentpack/internal/gateway/projectartifacts"
	"github.com/olegpustovit/agentpack/internal/mcp"
	"github.com/olegpustovit/agentpack/internal/native"
	"github.com/olegpustovit/agentpack/internal/state"
)

func (g *Gateway) appGitIdentity(ctx context.Context, account, id string) (state.GitIdentityDelivery, error) {
	identity, err := g.gitHubIdentityFor(ctx, account, id)
	if errors.Is(err, errGitHubIdentityMissing) || errors.Is(err, errGitHubInput) {
		return state.GitIdentityDelivery{}, projectartifacts.ErrAppGitIdentity
	}
	return identity, err
}

func (g *Gateway) appSecret(ctx context.Context, account, id, name string) (native.MCPEnvironment, bool) {
	if id == "" {
		return g.matchedAppSecret(ctx, account, name)
	}
	row, err := g.loadMCPRow(ctx, id)
	if err != nil || row.Kind != mcp.CredentialEnv || row.Account != account {
		return native.MCPEnvironment{}, false
	}
	c, err := g.decodeStaticMCP(row)
	if err != nil {
		return native.MCPEnvironment{}, false
	}
	return c.State.Env.Select(name)
}

// matchedAppSecret resolves an unbound project secret to the owner's one connected Vault env
// connection that provides it: adding a secret to the Vault is the owner's choice to use it in
// their projects. Two connections providing the name, or another account, still need a binding.
func (g *Gateway) matchedAppSecret(ctx context.Context, account, name string) (native.MCPEnvironment, bool) {
	var owner bool
	if err := g.store.Reader.QueryRowContext(ctx, "SELECT EXISTS(SELECT 1 FROM users WHERE email=? AND role='owner' AND disabled=0)", account).Scan(&owner); err != nil || !owner {
		return native.MCPEnvironment{}, false
	}
	rows, err := g.store.Credentials().MCPForAccount(ctx, account)
	if err != nil {
		return native.MCPEnvironment{}, false
	}
	var value native.MCPEnvironment
	found := false
	for _, row := range rows {
		if row.Kind != mcp.CredentialEnv {
			continue
		}
		c, err := g.decodeStaticMCP(row)
		if err != nil {
			return native.MCPEnvironment{}, false
		}
		if c.State.Status != mcpStatusConnected {
			continue
		}
		if v, ok := c.State.Env.Select(name); ok {
			if found {
				return native.MCPEnvironment{}, false
			}
			value, found = v, true
		}
	}
	return value, found
}

func (g *Gateway) ServeOfflineApps(w http.ResponseWriter, r *http.Request, node string) bool {
	return g.projectsService().ServeOfflineApps(w, r, node)
}
