package gateway

import (
	"context"
	"database/sql"
	"encoding/json"
	"errors"
	"net/http"

	"github.com/olegpustovit/agentpack/internal/gateway/mesh"
	"github.com/olegpustovit/agentpack/internal/native"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/state"
)

const mcpFinishRotationRoute = "POST /api/mcp/credentials/{id}/finish-rotation"

func (g *Gateway) rotateMCPWithAuthority(ctx context.Context, client *mesh.VaultAuthority, authorityErr error, row state.MCPCredential, failedGeneration int64) error {
	cell, err := readMCPSealedCell(row)
	if err != nil {
		return err
	}
	return g.withVaultReader(func(codec vaultCodec) error {
		metadata, snapshot, err := sealedOAuthRefreshSnapshot(codec, row, cell)
		if err != nil {
			return err
		}
		if proceed, err := g.shouldRefreshMCP(ctx, metadata, failedGeneration); !proceed {
			return err
		}
		if authorityErr != nil {
			return authorityErr
		}
		ctx := context.WithoutCancel(ctx)
		renewer, err := g.store.NodeID(ctx)
		if err != nil {
			return err
		}
		rotate, err := snapshot.PrepareRotation(renewer, mcpStatusConnected)
		if err != nil {
			return err
		}
		creds := g.store.Credentials()
		matches := func(current state.MCPCredential) bool {
			return current.Sealed && current.Client == "" && current.Account == row.Account && current.State == row.State
		}
		var sealed string
		return client.RotateMCP(ctx, native.MeshSecretCapability(codec.key, true), row.ID, cell.Generation, func() error {
			current, err := creds.MCP(ctx, row.ID)
			if err != nil || !matches(current) {
				return state.ErrMCPRotationCredentialChanged
			}
			provider := mcpOutboundClient()
			defer provider.CloseIdleConnections()
			payload, expiry, err := rotate(ctx, provider)
			if err != nil {
				return err
			}
			next := cell
			next.Generation++
			next.Revision++
			next.Payload, next.ExpiresAt, next.Status = payload, expiry, mcpStatusConnected
			body, err := json.Marshal(next)
			sealed = string(body)
			return err
		}, func(reservation state.MCPRotation) error {
			return creds.CommitMCPRotation(ctx, reservation, "", func(previous, _ state.MCPCredential) (string, error) {
				if !matches(previous) {
					return "", state.ErrMCPRotationCredentialChanged
				}
				return sealed, nil
			})
		})
	})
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
