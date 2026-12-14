package gateway

import (
	"context"
	"database/sql"
	"encoding/json"
	"errors"
	"math"
	"net/http"
	"time"

	"github.com/modelcontextprotocol/go-sdk/auth"

	"github.com/olegpustovit/agentpack/internal/gateway/mesh"
	"github.com/olegpustovit/agentpack/internal/mcp"
	"github.com/olegpustovit/agentpack/internal/native"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/state"
	"github.com/olegpustovit/agentpack/internal/vaultfence"
)

const mcpFinishLoginRoute = "POST /api/mcp/logins/{login}/finish"

func (g *Gateway) startStagedMCPLogin(authority *mesh.VaultAuthority, login *mcpLogin, input mcpLoginInput, match, label string, config auth.AuthorizationCodeHandlerConfig) (*mcpLogin, string, error) {
	g.mcpBroker.addLogin(login)
	ctx, cancel := context.WithTimeout(context.Background(), mcpLoginLifetime)
	obs.Go("gateway.mcp_staged_login", func() {
		defer cancel()
		defer config.Client.CloseIdleConnections()
		defer close(login.done)
		ctx, event := obs.Start(ctx, "mcp.credentials", "staged OAuth login")
		defer event.End()
		previous, err := g.store.Credentials().MCPLoginCandidate(ctx, login.account, match, label)
		if err == nil && previous.ID != "" && !previous.Sealed {
			err = errors.New("seal the legacy MCP credential before replacing it with a staged login")
		}
		if err == nil {
			err = native.RunFencedOAuthLogin(ctx, config, func(ctx context.Context, handler *auth.AuthorizationCodeHandler, client *http.Client) error {
				return authorizeMCP(ctx, handler, input.URL, client)
			}, func(exchange native.OAuthLoginExchange) error {
				return g.commitStagedMCPLogin(ctx, authority, login, previous, match, label, input.Modules, exchange)
			})
		}
		login.err = err
		if err != nil {
			event.Fail(err)
		}
	})
	select {
	case authorizeURL := <-login.authorize:
		return login, authorizeURL, nil
	case <-login.done:
		return nil, "", login.err
	case <-time.After(45 * time.Second):
		cancel()
		return nil, "", errors.New("the MCP server's authorization server did not respond")
	}
}

func (g *Gateway) commitStagedMCPLogin(ctx context.Context, authority *mesh.VaultAuthority, login *mcpLogin, previous state.MCPCredential, match, label string, modules []string, exchange native.OAuthLoginExchange) error {
	creds := g.store.Credentials()
	check := func() error {
		current, err := creds.MCPLoginCandidate(ctx, login.account, match, label)
		if err != nil {
			return err
		}
		if current.ID != previous.ID || current.Client != previous.Client || current.State != previous.State {
			return state.ErrMCPLoginChanged
		}
		if !g.accountEnabled(ctx, login.account) {
			return vaultfence.ErrDenied
		}
		return nil
	}
	if err := check(); err != nil {
		return err
	}
	node, err := g.store.NodeID(ctx)
	if err != nil {
		return err
	}
	row := state.MCPCredential{ID: previous.ID, Kind: mcp.CredentialOAuth, Account: login.account, Match: match, Label: label, CreatedNode: node}
	return g.withVaultReader(func(codec vaultCodec) error {
		cell := mcpSealedCell{vaultEnvelope: vaultEnvelope{Format: vaultSealFormat, Revision: 1}, Generation: 1, Status: mcpStatusConnected}
		if previous.ID == "" {
			row.ID = "mcpc-" + network.RandomToken()[:24]
		} else {
			old, err := readMCPSealedCell(previous)
			if err != nil {
				return err
			}
			if old.Generation <= 0 || old.Generation == math.MaxInt64 || old.Revision == math.MaxUint64 {
				return errors.New("sealed MCP login revision exhausted")
			}
			record := mcpSealRecord(previous)
			record.Revision = old.Revision
			if _, err := codec.codec.PrepareSealedOAuthRefresh(record, codec.key, old.Payload, old.Generation); err != nil {
				return err
			}
			cell.Generation, cell.Revision = old.Generation+1, old.Revision+1
		}
		return authority.ExchangeMCPLogin(ctx, native.MeshSecretCapability(codec.key, true), login.id, func() error {
			if err := check(); err != nil {
				return err
			}
			record := mcpSealRecord(row)
			record.Revision = cell.Revision
			sealed, err := exchange(codec.codec, codec.key, record, cell.Generation, node)
			if err != nil {
				return err
			}
			cell.Payload, cell.Issuer, cell.ExpiresAt = sealed.Payload, sealed.Issuer, sealed.Expiry
			body, err := json.Marshal(cell)
			row.State = string(body)
			return err
		}, func(receipt vaultfence.OAuthExchangeReceipt) error {
			local := state.MCPLoginReceipt{LoginID: login.id, Actor: receipt.Actor, Operation: receipt.Operation, Epoch: receipt.Epoch}
			if err := creds.CommitMCPLogin(ctx, previous, row, modules, local); err != nil {
				return err
			}
			login.credentialID = row.ID
			g.credentialsChanged()
			return nil
		})
	})
}

func (g *Gateway) finishCommittedMCPLogin(w http.ResponseWriter, r *http.Request) {
	actor, account, ok := credentialAccount(r)
	if !ok || (actor.Kind != "browser" && actor.Kind != "local") || !g.accountEnabled(r.Context(), account) {
		http.Error(w, "the owning account is required to recover an OAuth login", http.StatusForbidden)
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
	loginID := r.PathValue("login")
	var credentialID string
	err = g.withVaultReader(func(codec vaultCodec) error {
		return authority.RecoverMCPLogin(ctx, native.MeshSecretCapability(codec.key, true), loginID, func() (vaultfence.OAuthExchangeReceipt, error) {
			row, receipt, err := g.store.Credentials().CommittedMCPLogin(ctx, account, loginID)
			if err != nil {
				return vaultfence.OAuthExchangeReceipt{}, err
			}
			cell, err := readMCPSealedCell(row)
			if err != nil {
				return vaultfence.OAuthExchangeReceipt{}, err
			}
			record := mcpSealRecord(row)
			record.Revision = cell.Revision
			if err := codec.codec.VerifySealedOAuthLogin(record, codec.key, cell.Payload, cell.Generation); err != nil {
				return vaultfence.OAuthExchangeReceipt{}, err
			}
			credentialID = row.ID
			return vaultfence.OAuthExchangeReceipt{Actor: receipt.Actor, Operation: receipt.Operation, Epoch: receipt.Epoch}, nil
		})
	})
	if errors.Is(err, sql.ErrNoRows) {
		http.Error(w, "no recoverable local MCP login commit", http.StatusNotFound)
		return
	}
	if err != nil {
		credentialFailure(w, r, err)
		return
	}
	network.WriteJSON(w, map[string]string{"credential_id": credentialID})
}
