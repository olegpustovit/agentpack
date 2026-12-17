package gateway

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"math"
	"slices"
	"time"

	"github.com/olegpustovit/agentpack/internal/mcp"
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

func mcpSealRecord(row state.MCPCredential) native.SecretRecord {
	return native.SecretRecord{Table: "mcp_credentials", Account: row.Account, Row: row.ID}
}

func readMCPSealedCell(row state.MCPCredential) (mcpSealedCell, error) {
	var cell mcpSealedCell
	if !row.Sealed || row.Client != "" || json.Unmarshal([]byte(row.State), &cell) != nil || cell.Format != vaultSealFormat || cell.Revision == 0 {
		return cell, errors.New("invalid sealed MCP credential")
	}
	return cell, nil
}

func openSealedMCP(codec vaultCodec, row state.MCPCredential) (mcpSealedCell, native.MCPRecord, error) {
	cell, err := readMCPSealedCell(row)
	if err != nil {
		return cell, native.MCPRecord{}, err
	}
	record := mcpSealRecord(row)
	record.Revision = cell.Revision
	payload, err := codec.codec.OpenMCPRecord(record, codec.key, cell.Payload)
	if err != nil {
		return cell, native.MCPRecord{}, fmt.Errorf("open sealed MCP credential: %w", err)
	}
	if payload.State.Generation != cell.Generation {
		return cell, native.MCPRecord{}, errors.New("invalid sealed MCP credential generation")
	}
	return cell, payload, nil
}

func sealMCP(codec vaultCodec, previous, next state.MCPCredential) (string, error) {
	var cell mcpSealedCell
	var payload native.MCPRecord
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
		payload.Client = native.MCPOAuthClient{}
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
	if cell.Revision == math.MaxUint64 {
		return "", errors.New("sealed credential revision exhausted")
	}
	record := mcpSealRecord(next)
	record.Revision = cell.Revision + 1
	body, err := codec.codec.SealMCPRecord(record, codec.key, payload)
	cell.vaultEnvelope = vaultEnvelope{Format: vaultSealFormat, Revision: record.Revision, Payload: body}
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

func sealedOAuthRefreshSnapshot(codec vaultCodec, row state.MCPCredential, cell mcpSealedCell) (mcpCredential, native.OAuthRefreshSnapshot, error) {
	record := mcpSealRecord(row)
	record.Revision = cell.Revision
	snapshot, err := codec.codec.PrepareSealedOAuthRefresh(record, codec.key, cell.Payload, cell.Generation)
	if err != nil {
		return mcpCredential{}, native.OAuthRefreshSnapshot{}, err
	}
	return mcpRefreshMetadata(row, snapshot), snapshot, nil
}

func mcpRefreshMetadata(row state.MCPCredential, snapshot native.OAuthRefreshSnapshot) mcpCredential {
	metadata := mcpCredentialFromRow(row)
	metadata.State = native.MCPCredentialState{Generation: snapshot.Generation, Renewer: snapshot.Renewer, Status: snapshot.Status,
		Token: &native.MCPToken{IssuedAt: snapshot.IssuedAt, Expiry: snapshot.Expiry}}
	return metadata
}

func (g *Gateway) mcpRenewalSnapshot(row state.MCPCredential) (mcpCredential, native.OAuthRefreshSnapshot, error) {
	if !row.Sealed {
		snapshot, err := native.PrepareLegacyOAuthRefresh(row.Client, row.State)
		return mcpRefreshMetadata(row, snapshot), snapshot, err
	}
	cell, err := readMCPSealedCell(row)
	if err != nil {
		return mcpCredential{}, native.OAuthRefreshSnapshot{}, err
	}
	var metadata mcpCredential
	var snapshot native.OAuthRefreshSnapshot
	err = g.withVaultReader(func(codec vaultCodec) error {
		var err error
		metadata, snapshot, err = sealedOAuthRefreshSnapshot(codec, row, cell)
		snapshot.PrepareRotation = nil // The authenticated rotation operation needs the key held by this reader.
		return err
	})
	return metadata, snapshot, err
}

// loadCodeMCPCredential checks readability for discovery and ACL decisions.
// Credential values are only projected by the authorized bridge dispatch.
func (g *Gateway) loadCodeMCPCredential(ctx context.Context, id string) (mcpCredential, error) {
	row, err := g.loadMCPRow(ctx, id)
	if err != nil {
		return mcpCredential{}, err
	}
	metadata := mcpCredentialFromRow(row)
	if !row.Sealed {
		metadata.State.Status, err = native.LegacyMCPStatus(row.Client, row.State)
		return metadata, err
	}
	cell, err := readMCPSealedCell(row)
	if err != nil {
		return mcpCredential{}, err
	}
	err = g.withVaultReader(func(codec vaultCodec) error {
		record := mcpSealRecord(row)
		record.Revision = cell.Revision
		var err error
		metadata.State.Status, err = codec.codec.SealedMCPStatus(record, codec.key, cell.Payload, cell.Generation)
		return err
	})
	return metadata, err
}

func (g *Gateway) decodeStaticMCP(row state.MCPCredential) (mcpCredential, error) {
	if !row.Sealed {
		return g.decodeMCPCredential(row)
	}
	cell, err := readMCPSealedCell(row)
	if err != nil {
		return mcpCredential{}, err
	}
	var view native.StaticMCPDelivery
	err = g.withVaultReader(func(codec vaultCodec) error {
		record := mcpSealRecord(row)
		record.Revision = cell.Revision
		var err error
		view, err = codec.codec.SealedStaticMCPDelivery(record, codec.key, cell.Payload, cell.Generation)
		return err
	})
	if err != nil {
		return mcpCredential{}, err
	}
	credential := mcpCredentialFromRow(row)
	credential.State = native.MCPCredentialState{
		Generation: view.Generation,
		Status:     view.Status,
		Headers:    view.Headers,
		Env:        view.Env,
		UpdatedAt:  view.UpdatedAt,
	}
	return credential, nil
}

func (g *Gateway) loadMCPForBridge(ctx context.Context, id string) (mcpCredential, error) {
	row, err := g.loadMCPRow(ctx, id)
	if err != nil {
		return mcpCredential{}, err
	}
	if row.Kind != mcp.CredentialOAuth {
		return g.decodeStaticMCP(row)
	}
	var view native.OAuthDelivery
	if !row.Sealed {
		view, err = native.LegacyOAuthDelivery(row.State)
	} else {
		cell, err := readMCPSealedCell(row)
		if err != nil {
			return mcpCredential{}, err
		}
		err = g.withVaultReader(func(codec vaultCodec) error {
			record := mcpSealRecord(row)
			record.Revision = cell.Revision
			var err error
			view, err = codec.codec.SealedOAuthDelivery(record, codec.key, cell.Payload, cell.Generation)
			return err
		})
		if err != nil {
			return mcpCredential{}, err
		}
	}
	if err != nil {
		return mcpCredential{}, err
	}
	credential := mcpCredentialFromRow(row)
	credential.State = native.MCPCredentialState{Generation: view.Generation, Status: view.Status, Renewer: view.Renewer, Headers: view.Headers, Env: view.Env}
	if token := view.Token; token != nil {
		credential.State.Token = &native.MCPToken{IssuedAt: token.IssuedAt, Expiry: token.Expiry}
	}
	return credential, nil
}
