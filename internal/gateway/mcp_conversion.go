package gateway

import (
	"bytes"
	"context"
	"crypto/hmac"
	"crypto/rand"
	"crypto/sha256"
	"database/sql"
	"encoding/json"
	"errors"
	"io"
	"math"
	"net/http"
	"net/url"

	"github.com/olegpustovit/agentpack/internal/gateway/mesh"
	"github.com/olegpustovit/agentpack/internal/native"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/state"
	"golang.org/x/oauth2"
)

const mcpConvertRoute = "POST /api/mcp/credentials/{id}/seal"
const mcpProofPath = "/api/sync/vault/mcp-proof"
const mcpProofRoute = "POST " + mcpProofPath

var errMCPConversionPeer = errors.New("MCP credential conversion requires matching state on every enrolled peer")
var errMCPConversionUnsupported = errors.New("MCP conversion requires a renewable OAuth credential with a known authentication style")

type mcpProofRequest struct {
	ID    string   `json:"id"`
	Nonce [32]byte `json:"nonce"`
}

func mcpSnapshotProof(key *[32]byte, nonce, digest [32]byte) []byte {
	mac := hmac.New(sha256.New, key[:])
	mac.Write([]byte("agentpack vault legacy MCP proof v1\x00"))
	mac.Write(nonce[:])
	mac.Write(digest[:])
	return mac.Sum(nil)
}

func (g *Gateway) serveMCPConversionProof(w http.ResponseWriter, r *http.Request) {
	ctx := r.Context()
	peer, _ := ctx.Value(replicaPeerKey{}).(string)
	if !g.MeshPeer(peer) {
		http.NotFound(w, r)
		return
	}
	var request mcpProofRequest
	if !network.ReadJSONLimit(w, r, &request, 1024) {
		return
	}
	if request.ID == "" || request.Nonce == ([32]byte{}) {
		badRequest(w, "invalid MCP conversion challenge")
		return
	}
	authority, err := g.vaultAuthority(ctx)
	if err != nil {
		credentialFailure(w, r, err)
		return
	}
	if authority == nil {
		http.NotFound(w, r)
		return
	}
	err = g.withVaultReader(func(codec vaultCodec) error {
		if err := authority.ServeHistory(ctx, peer, native.MeshSecretCapability(codec.key, true)); err != nil {
			return err
		}
		snapshot, err := g.store.Credentials().MCPLegacy(ctx, request.ID)
		if err != nil {
			return err
		}
		if snapshot.Row.Sealed {
			return errMCPConversionPeer
		}
		network.WriteJSON(w, mcpSnapshotProof(codec.key, request.Nonce, snapshot.Digest))
		return nil
	})
	if err != nil {
		credentialFailure(w, r, err)
	}
}

func (g *Gateway) proveMCPConversion(ctx context.Context, codec vaultCodec, peers []string, snapshot state.MCPLegacySnapshot, targetFor func(context.Context, string) (*url.URL, error)) error {
	client := &http.Client{Transport: mesh.Transport, CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse }}
	for _, peer := range peers {
		if !g.MeshPeer(peer) {
			return errMCPConversionPeer
		}
		target, err := targetFor(ctx, peer)
		if err != nil {
			return errMCPConversionPeer
		}
		var nonce [32]byte
		rand.Read(nonce[:])
		body, err := json.Marshal(mcpProofRequest{ID: snapshot.Row.ID, Nonce: nonce})
		if err != nil {
			return err
		}
		endpoint := *target
		endpoint.Path = mcpProofPath
		request, err := http.NewRequestWithContext(ctx, http.MethodPost, endpoint.String(), bytes.NewReader(body))
		if err != nil {
			return errMCPConversionPeer
		}
		request.Header.Set("Content-Type", "application/json")
		response, err := client.Do(request)
		if err != nil {
			return errMCPConversionPeer
		}
		var proof []byte
		err = json.NewDecoder(io.LimitReader(response.Body, 128)).Decode(&proof)
		response.Body.Close()
		if response.StatusCode != http.StatusOK || err != nil || !hmac.Equal(proof, mcpSnapshotProof(codec.key, nonce, snapshot.Digest)) {
			return errMCPConversionPeer
		}
	}
	return nil
}

func (g *Gateway) convertLegacyMCP(ctx context.Context, account, id string, targetFor func(context.Context, string) (*url.URL, error)) error {
	authority, err := g.vaultAuthority(ctx)
	if err != nil {
		return err
	}
	if authority == nil {
		return errVaultWriteFence
	}
	credentials := g.store.Credentials()
	snapshot, err := credentials.MCPLegacy(ctx, id)
	if errors.Is(err, sql.ErrNoRows) || err == nil && snapshot.Row.Account != account {
		return errMCPCredentialNotFound
	}
	if err != nil {
		return err
	}
	if snapshot.Row.Sealed {
		return nil
	}
	legacy, err := g.decodeMCPCredential(snapshot.Row)
	if err != nil {
		return err
	}
	style := oauth2.AuthStyle(legacy.Client.AuthStyle)
	if legacy.State.Generation <= 0 || legacy.State.Generation == math.MaxInt64 || legacy.State.Token == nil || legacy.State.Token.RefreshToken == "" || (style != oauth2.AuthStyleInHeader && style != oauth2.AuthStyleInParams) {
		return errMCPConversionUnsupported
	}
	err = g.withVaultReader(func(codec vaultCodec) error {
		sealed, err := sealLegacyMCP(codec, snapshot.Row, legacy)
		if err != nil {
			return err
		}
		return authority.ConvertMCP(ctx, native.MeshSecretCapability(codec.key, true), id, func(peers []string) error {
			return g.proveMCPConversion(ctx, codec, peers, snapshot, targetFor)
		}, func() error {
			return credentials.ConvertMCPLegacy(ctx, id, account, snapshot.Digest, sealed)
		})
	})
	if err == nil {
		g.credentialsChanged()
	}
	return err
}

// Preserve the stored OAuth and token JSON, including fields this reader does not interpret.
func sealLegacyMCP(codec vaultCodec, row state.MCPCredential, legacy mcpCredential) (string, error) {
	record := mcpSealRecord(row)
	record.Revision = 1
	payload, err := codec.codec.SealLegacyMCPRecord(record, codec.key, row.Client, row.State)
	if err != nil {
		return "", err
	}
	envelope := vaultEnvelope{Format: vaultSealFormat, Revision: record.Revision, Payload: payload}
	info := legacy.info()
	cell := mcpSealedCell{vaultEnvelope: envelope, Generation: legacy.State.Generation, Status: info.Status, Issuer: info.Issuer, ExpiresAt: info.ExpiresAt, Names: info.Names}
	encoded, err := json.Marshal(cell)
	return string(encoded), err
}

func (g *Gateway) serveConvertLegacyMCP(w http.ResponseWriter, r *http.Request) {
	_, account, ok := credentialAccount(r)
	if !ok {
		http.Error(w, "an enabled account is required for MCP credentials", http.StatusForbidden)
		return
	}
	if err := g.convertLegacyMCP(r.Context(), account, r.PathValue("id"), g.tailnetTarget); err != nil {
		credentialFailure(w, r, err)
		return
	}
	network.WriteJSON(w, map[string]bool{"sealed": true})
}
