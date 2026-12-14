package gateway

import (
	"context"
	"database/sql"
	"encoding/json"
	"errors"
	"math"
	"net/http"

	"github.com/olegpustovit/agentpack/internal/gateway/mesh"
	"github.com/olegpustovit/agentpack/internal/native"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/state"
	"golang.org/x/oauth2"
)

const mcpFinishRotationRoute = "POST /api/mcp/credentials/{id}/finish-rotation"

func (g *Gateway) rotateMCPWithAuthority(ctx context.Context, client *mesh.VaultAuthority, credential mcpCredential) (mcpCredential, error) {
	generation := credential.State.Generation
	if !credential.sealed || generation <= 0 || generation == math.MaxInt64 || credential.State.Token == nil || credential.State.Token.RefreshToken == "" {
		return credential, errors.New("staged MCP rotation requires a sealed renewable credential")
	}
	style := oauth2.AuthStyle(credential.Client.AuthStyle)
	if style != oauth2.AuthStyleInHeader && style != oauth2.AuthStyleInParams {
		return credential, errors.New("staged MCP rotation requires a known provider authentication style")
	}
	err := g.withVaultReader(func(codec vaultCodec) error {
		var result *oauth2.Token
		return client.RotateMCP(ctx, native.MeshSecretCapability(codec.key, true), credential.ID, generation, func() error {
			var err error
			result, err = requestMCPRotation(ctx, credential)
			return err
		}, func(reservation state.MCPRotation) error {
			next, err := g.mcpRotatedState(ctx, credential, result)
			if err != nil {
				return err
			}
			body, err := json.Marshal(next)
			if err != nil {
				return err
			}
			defer clear(body)
			return g.store.Credentials().CommitMCPRotation(ctx, reservation, string(body), func(previous, next state.MCPCredential) (string, error) { return sealMCP(codec, previous, next) })
		})
	})
	if err != nil {
		return credential, err
	}
	return g.loadMCPCredential(ctx, credential.ID)
}

func (g *Gateway) finishCommittedMCP(w http.ResponseWriter, r *http.Request) {
	_, account, allowed := credentialAccount(r)
	if !allowed {
		http.Error(w, "an enabled account is required for MCP credentials", http.StatusForbidden)
		return
	}
	ctx := r.Context()
	authority, err := g.vaultAuthority(ctx)
	if err != nil {
		credentialFailure(w, r, err)
		return
	}
	if authority == nil {
		http.NotFound(w, r)
		return
	}
	var receipt state.MCPRotation
	err = g.withVaultReader(func(codec vaultCodec) error {
		var err error
		receipt, err = authority.FinishCommittedMCP(ctx, native.MeshSecretCapability(codec.key, true), account, r.PathValue("id"))
		return err
	})
	if errors.Is(err, sql.ErrNoRows) {
		http.Error(w, "no recoverable local MCP rotation commit", http.StatusNotFound)
		return
	}
	if err != nil {
		credentialFailure(w, r, err)
		return
	}
	network.WriteJSON(w, struct {
		Operation  string `json:"operation_id"`
		Generation int64  `json:"reserved_generation"`
	}{receipt.OperationID, receipt.Generation})
}
