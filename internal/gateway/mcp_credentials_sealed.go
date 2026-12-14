package gateway

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"math"
	"slices"
	"time"

	"github.com/olegpustovit/agentpack/internal/native"
	"github.com/olegpustovit/agentpack/internal/state"
)

type mcpSealedCell struct {
	vaultEnvelope
	Generation int64     `json:"generation"`
	Status     string    `json:"status"`
	Issuer     string    `json:"issuer,omitempty"`
	ExpiresAt  time.Time `json:"expires_at,omitzero"`
	Names      []string  `json:"names,omitempty"`
}

type mcpSealedPayload struct {
	Client mcpOAuthClient     `json:"client"`
	State  mcpCredentialState `json:"state"`
}

func mcpSealRecord(row state.MCPCredential) native.SecretRecord {
	return native.SecretRecord{Table: "mcp_credentials", Account: row.Account, Row: row.ID}
}

func openSealedMCP(codec vaultCodec, row state.MCPCredential) (mcpSealedCell, mcpSealedPayload, error) {
	var cell mcpSealedCell
	var payload mcpSealedPayload
	if row.Client != "" || json.Unmarshal([]byte(row.State), &cell) != nil {
		return cell, payload, errors.New("invalid sealed MCP credential")
	}
	if err := codec.open(mcpSealRecord(row), cell.vaultEnvelope, &payload); err != nil {
		return cell, mcpSealedPayload{}, fmt.Errorf("open sealed MCP credential: %w", err)
	}
	if payload.State.Generation != cell.Generation {
		return cell, mcpSealedPayload{}, errors.New("invalid sealed MCP credential generation")
	}
	return cell, payload, nil
}

func sealMCP(codec vaultCodec, previous, next state.MCPCredential) (string, error) {
	var cell mcpSealedCell
	var payload mcpSealedPayload
	var oldGeneration int64
	if previous.Sealed {
		old, opened, err := openSealedMCP(codec, previous)
		if err != nil {
			return "", err
		}
		cell.Revision = old.Revision
		oldGeneration = old.Generation
		payload.Client = opened.Client
	}
	if next.Client != "" {
		payload.Client = mcpOAuthClient{}
		if json.Unmarshal([]byte(next.Client), &payload.Client) != nil {
			return "", errors.New("invalid MCP client for sealing")
		}
	}
	if json.Unmarshal([]byte(next.State), &payload.State) != nil {
		return "", errors.New("invalid MCP state for sealing")
	}
	if previous.Sealed && next.Client != "" && oldGeneration >= payload.State.Generation {
		if oldGeneration == math.MaxInt64 {
			return "", errors.New("sealed MCP generation exhausted")
		}
		payload.State.Generation = oldGeneration + 1
	}
	info := (mcpCredential{Client: payload.Client, State: payload.State}).info()
	cell.Generation, cell.Status, cell.Issuer, cell.ExpiresAt, cell.Names = payload.State.Generation, info.Status, info.Issuer, info.ExpiresAt, info.Names
	envelope, err := codec.seal(mcpSealRecord(next), cell.Revision, payload)
	cell.vaultEnvelope = envelope
	if err != nil {
		return "", err
	}
	encoded, err := json.Marshal(cell)
	return string(encoded), err
}

// withMCPSeal keeps existing legacy writes available. Sealed writes run only
// inside an explicitly installed fence covering the database commit.
func (g *Gateway) withMCPSeal(ctx context.Context, write func(state.MCPSeal) error) error {
	return g.withVaultWriter(ctx, func(codec *vaultCodec) error {
		if codec == nil {
			return write(nil)
		}
		return write(func(previous, next state.MCPCredential) (string, error) {
			return sealMCP(*codec, previous, next)
		})
	})
}

func (g *Gateway) listMCPInfos(ctx context.Context, account string) ([]MCPCredentialInfo, error) {
	rows, err := g.store.Credentials().MCPMetadataForAccount(ctx, account)
	if err != nil {
		return nil, err
	}
	infos := make([]MCPCredentialInfo, 0, len(rows))
	for _, row := range rows {
		info := mcpCredentialFromRow(row).info()
		if json.Unmarshal([]byte(row.State), &info) != nil {
			return nil, errors.New("invalid MCP credential metadata")
		}
		slices.Sort(info.Names)
		infos = append(infos, info)
	}
	return infos, nil
}
