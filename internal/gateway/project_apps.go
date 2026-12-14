package gateway

import (
	"context"
	"net/http"
	"strings"

	"github.com/olegpustovit/agentpack/internal/mcp"
)

func (g *Gateway) appSecret(ctx context.Context, account, id, name string) (string, bool) {
	if id == "" {
		return g.matchedAppSecret(ctx, account, name)
	}
	c, err := g.loadMCPCredential(ctx, id)
	value, ok := c.State.Env[name]
	return value, err == nil && c.Kind == mcp.CredentialEnv && c.Account == account && ok && !strings.ContainsRune(value, 0)
}

// matchedAppSecret resolves an unbound project secret to the owner's one connected Vault env
// connection that provides it: adding a secret to the Vault is the owner's choice to use it in
// their projects. Two connections providing the name, or another account, still need a binding.
func (g *Gateway) matchedAppSecret(ctx context.Context, account, name string) (string, bool) {
	var owner bool
	if err := g.store.Reader.QueryRowContext(ctx, "SELECT EXISTS(SELECT 1 FROM users WHERE email=? AND role='owner' AND disabled=0)", account).Scan(&owner); err != nil || !owner {
		return "", false
	}
	credentials, err := g.listMCPCredentials(ctx, account)
	if err != nil {
		return "", false
	}
	var value string
	found := 0
	for _, c := range credentials {
		if v, ok := c.State.Env[name]; ok && c.Kind == mcp.CredentialEnv && c.State.Status == mcpStatusConnected && !strings.ContainsRune(v, 0) {
			value, found = v, found+1
		}
	}
	return value, found == 1
}

func (g *Gateway) ServeOfflineApps(w http.ResponseWriter, r *http.Request, node string) bool {
	return g.projectsService().ServeOfflineApps(w, r, node)
}
