package gateway

import (
	"context"
	"encoding/json"
	"errors"
	"math"

	"github.com/olegpustovit/agentpack/internal/gateway/mesh"
	"github.com/olegpustovit/agentpack/internal/native"
	"github.com/olegpustovit/agentpack/internal/state"
	"golang.org/x/oauth2"
)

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
