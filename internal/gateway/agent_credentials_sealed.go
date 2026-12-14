package gateway

import (
	"context"
	"encoding/json"
	"errors"
	"strings"
	"time"

	"github.com/olegpustovit/agentpack/internal/native"
	"github.com/olegpustovit/agentpack/internal/network"
)

type sealedAgentCell struct {
	vaultEnvelope
	Rev       int64     `json:"rev"`
	Modified  int64     `json:"modified"`
	Node      string    `json:"node,omitempty"`
	SignedIn  bool      `json:"signed_in"`
	ExpiresAt time.Time `json:"expires_at,omitzero"`
}

func agentSealRecord(key string) native.SecretRecord {
	return native.SecretRecord{Table: "agent_credentials", Account: "mesh", Row: key}
}

func openSealedAgent(codec vaultCodec, key string, value []byte) (sealedAgentCell, sharedAgentCredential, error) {
	var cell sealedAgentCell
	var shared sharedAgentCredential
	if json.Unmarshal(value, &cell) != nil {
		return cell, shared, errors.New("invalid sealed agent sign-in")
	}
	if err := codec.open(agentSealRecord(key), cell.vaultEnvelope, &shared); err != nil {
		return cell, sharedAgentCredential{}, err
	}
	if shared.Rev != cell.Rev || shared.Modified != cell.Modified || shared.Node != cell.Node || (shared.Data != nil) != cell.SignedIn {
		return cell, sharedAgentCredential{}, errors.New("sealed agent sign-in metadata mismatch")
	}
	shared.sealed = true
	return cell, shared, nil
}

func sealAgent(codec vaultCodec, key string, previous []byte, shared sharedAgentCredential) ([]byte, error) {
	var revision uint64
	if previous != nil {
		cell, _, err := openSealedAgent(codec, key, previous)
		if err != nil {
			return nil, err
		}
		if cell.Rev > shared.Rev || cell.Rev == shared.Rev && !cell.SignedIn && shared.Data != nil {
			return nil, errors.New("agent sign-in revision changed before publish")
		}
		revision = cell.Revision
	}
	name, _, _ := strings.Cut(key, "/")
	cell := sealedAgentCell{Rev: shared.Rev, Modified: shared.Modified, Node: shared.Node, SignedIn: len(shared.Data) != 0}
	if agent, ok := network.AgentEntry(name); ok && shared.Data != nil && agent.Login != nil && agent.Login.FreshnessExpires && agent.Login.Freshness != nil {
		cell.ExpiresAt = agent.Login.Freshness(shared.Data)
	}
	envelope, err := codec.seal(agentSealRecord(key), revision, shared)
	if err != nil {
		return nil, err
	}
	cell.vaultEnvelope = envelope
	return json.Marshal(cell)
}

func (g *Gateway) sharedAgentMetadata(ctx context.Context, key string, expiry func([]byte) time.Time) (sealedAgentCell, error) {
	var cell sealedAgentCell
	value, sealed, err := g.store.Credentials().Agent(ctx, key, true)
	if err != nil || value == nil {
		return cell, err
	}
	if sealed {
		if json.Unmarshal(value, &cell) != nil || cell.Format != vaultSealFormat || cell.Revision == 0 {
			return cell, errors.New("invalid sealed agent sign-in metadata")
		}
		return cell, nil
	}
	var legacy sharedAgentCredential
	if err := json.Unmarshal(value, &legacy); err != nil {
		return cell, err
	}
	cell = sealedAgentCell{Rev: legacy.Rev, Modified: legacy.Modified, Node: legacy.Node, SignedIn: legacy.Data != nil}
	if cell.SignedIn && expiry != nil {
		cell.ExpiresAt = expiry(legacy.Data)
	}
	return cell, nil
}
