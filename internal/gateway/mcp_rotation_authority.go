package gateway

import (
	"context"
	"encoding/json"
	"errors"
	"math"

	"github.com/olegpustovit/agentpack/internal/state"
	"github.com/olegpustovit/agentpack/internal/vaultfence"
	"golang.org/x/oauth2"
)

func (g *Gateway) rotateMCPWithAuthority(ctx context.Context, client *vaultfence.Client, credential mcpCredential) (mcpCredential, error) {
	generation := credential.State.Generation
	if !credential.sealed || generation <= 0 || generation == math.MaxInt64 || credential.State.Token == nil || credential.State.Token.RefreshToken == "" {
		return credential, vaultfence.ErrDenied
	}
	style := oauth2.AuthStyle(credential.Client.AuthStyle)
	if style != oauth2.AuthStyleInHeader && style != oauth2.AuthStyleInParams {
		return credential, errors.New("staged MCP rotation requires a known provider authentication style")
	}
	err := g.withVaultReader(func(codec vaultCodec) error {
		if err := checkAuthorityReader(client, codec); err != nil {
			return err
		}
		op := vaultfence.NewOperation(vaultfence.Rotation, "mcp:"+credential.ID, generation)
		grant, err := client.Begin(ctx, op)
		if err != nil {
			return err
		}
		c := g.store.Credentials()
		reservation, err := c.ReserveMCPRotationForOperation(ctx, credential.ID, generation, grant.Epoch, grant.ID)
		if err != nil {
			return errors.Join(err, client.Cancel(ctx, grant))
		}
		if err := c.DispatchMCPRotation(ctx, reservation); err != nil {
			return err
		}
		if err := client.Start(ctx, grant); err != nil {
			return err
		}
		result, err := requestMCPRotation(ctx, credential)
		if err != nil {
			return errors.New("staged MCP rotation has an unknown provider outcome")
		}
		if err := client.Authorize(ctx, grant); err != nil {
			return err
		}
		next, err := g.mcpRotatedState(ctx, credential, result)
		if err != nil {
			return err
		}
		body, err := json.Marshal(next)
		if err != nil {
			return err
		}
		defer clear(body)
		if err := c.CommitMCPRotation(ctx, reservation, string(body), func(previous, next state.MCPCredential) (string, error) { return sealMCP(codec, previous, next) }); err != nil {
			return err
		}
		return client.Finish(ctx, grant)
	})
	if err != nil {
		return credential, err
	}
	return g.loadMCPCredential(ctx, credential.ID)
}
