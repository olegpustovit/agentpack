package gateway

import (
	"context"
	"encoding/json"
	"errors"
	"math"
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

func openSealedAgent(codec vaultCodec, key string, value []byte) (sealedAgentCell, native.AgentSignIn, error) {
	var cell sealedAgentCell
	if json.Unmarshal(value, &cell) != nil || cell.Format != vaultSealFormat || cell.Revision == 0 {
		return cell, native.AgentSignIn{}, errors.New("invalid sealed agent sign-in")
	}
	record := agentSealRecord(key)
	record.Revision = cell.Revision
	shared, err := codec.codec.OpenAgentSignIn(record, codec.key, cell.Payload)
	if err != nil {
		return cell, native.AgentSignIn{}, err
	}
	if shared.Rev != cell.Rev || shared.Modified != cell.Modified || shared.Node != cell.Node || shared.Present() != cell.SignedIn {
		return cell, native.AgentSignIn{}, errors.New("sealed agent sign-in metadata mismatch")
	}
	return cell, shared, nil
}

func sealAgent(codec vaultCodec, key string, previous []byte, shared native.AgentSignIn) ([]byte, error) {
	var revision uint64
	if previous != nil {
		cell, _, err := openSealedAgent(codec, key, previous)
		if err != nil {
			return nil, err
		}
		if cell.Rev > shared.Rev || cell.Rev == shared.Rev && !cell.SignedIn && shared.Present() {
			return nil, errors.New("agent sign-in revision changed before publish")
		}
		revision = cell.Revision
	}
	if revision == math.MaxUint64 {
		return nil, errors.New("sealed credential revision exhausted")
	}
	name, _, _ := strings.Cut(key, "/")
	cell := sealedAgentCell{Rev: shared.Rev, Modified: shared.Modified, Node: shared.Node}
	if agent, ok := network.AgentEntry(name); ok && agent.Login != nil && agent.Login.FreshnessExpires {
		cell.ExpiresAt = shared.Freshness(agent.Login.Freshness)
	}
	record := agentSealRecord(key)
	record.Revision = revision + 1
	payload, signedIn, err := codec.codec.SealAgentSignIn(record, codec.key, shared)
	if err != nil {
		return nil, err
	}
	cell.SignedIn = signedIn
	cell.vaultEnvelope = vaultEnvelope{Format: vaultSealFormat, Revision: record.Revision, Payload: payload}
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
	defer clear(value)
	legacy, err := native.DecodeAgentSignIn(value)
	if err != nil {
		return cell, err
	}
	cell = sealedAgentCell{Rev: legacy.Rev, Modified: legacy.Modified, Node: legacy.Node, SignedIn: legacy.Present(), ExpiresAt: legacy.Freshness(expiry)}
	return cell, nil
}
