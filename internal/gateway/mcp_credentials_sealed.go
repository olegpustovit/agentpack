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

const mcpSealFormat = 1

type mcpSealedCell struct {
	Format     int       `json:"seal_format"`
	Revision   uint64    `json:"seal_revision"`
	Generation int64     `json:"generation"`
	Status     string    `json:"status"`
	Issuer     string    `json:"issuer,omitempty"`
	ExpiresAt  time.Time `json:"expires_at,omitzero"`
	Names      []string  `json:"names,omitempty"`
	Payload    []byte    `json:"sealed_payload"`
}

type mcpSealedPayload struct {
	Client mcpOAuthClient     `json:"client"`
	State  mcpCredentialState `json:"state"`
}

func mcpSealRecord(row state.MCPCredential, revision uint64) native.SecretRecord {
	return native.SecretRecord{Table: "mcp_credentials", Account: row.Account, Row: row.ID, Revision: revision}
}

func openSealedMCP(codec native.SecretCodec, key *[32]byte, row state.MCPCredential) (mcpSealedCell, mcpSealedPayload, error) {
	var cell mcpSealedCell
	var payload mcpSealedPayload
	if row.Client != "" || json.Unmarshal([]byte(row.State), &cell) != nil || cell.Format != mcpSealFormat || cell.Revision == 0 {
		return cell, payload, errors.New("invalid sealed MCP credential")
	}
	data, err := codec.Open(mcpSealRecord(row, cell.Revision), key, cell.Payload)
	if err != nil {
		return cell, payload, fmt.Errorf("open sealed MCP credential: %w", err)
	}
	defer clear(data)
	if json.Unmarshal(data, &payload) != nil || payload.State.Generation != cell.Generation {
		return cell, mcpSealedPayload{}, errors.New("invalid sealed MCP credential payload")
	}
	return cell, payload, nil
}

func sealMCP(codec native.SecretCodec, key *[32]byte, previous, next state.MCPCredential) (string, error) {
	cell := mcpSealedCell{Format: mcpSealFormat, Revision: 1}
	var payload mcpSealedPayload
	var oldGeneration int64
	if previous.Sealed {
		old, opened, err := openSealedMCP(codec, key, previous)
		if err != nil {
			return "", err
		}
		if old.Revision == math.MaxUint64 {
			return "", errors.New("sealed MCP revision exhausted")
		}
		cell.Revision = old.Revision + 1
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
	data, err := json.Marshal(payload)
	if err != nil {
		return "", err
	}
	defer clear(data)
	cell.Payload, err = codec.Seal(mcpSealRecord(next, cell.Revision), key, data)
	if err != nil {
		return "", err
	}
	encoded, err := json.Marshal(cell)
	return string(encoded), err
}

// withMCPSeal keeps existing legacy writes available. Sealed writes run only
// inside an explicitly installed fence covering the database commit.
func (g *Gateway) withMCPSeal(ctx context.Context, write func(state.MCPSeal) error) error {
	fence := g.mcpBroker.sealWriteFence
	if fence == nil {
		return write(nil)
	}
	key, err := native.LoadMeshSecretKey(g.options.Home)
	if err != nil {
		return err
	}
	defer clear(key[:])
	return fence(ctx, native.MeshSecretCapability(key, true), func() error {
		return write(func(previous, next state.MCPCredential) (string, error) {
			return sealMCP(g.mcpBroker.sealCodec, key, previous, next)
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
