package gateway

import (
	"context"
	"encoding/hex"
	"encoding/json"
	"errors"
	"io"
	"net/http"

	"github.com/olegpustovit/agentpack/internal/gateway/mesh"
	"github.com/olegpustovit/agentpack/internal/native"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/state"
)

var errVaultHistoryReader = errors.New("peer has no matching sealed history reader")

type vaultReaderProbe func(context.Context, mesh.SharingConfig, []string, int) (map[string]native.SecretCapability, error)

// vaultHistoryReader inspects only the bytes selected for this response. The log
// retains credential changes even when their live rows are edited or deleted.
func vaultHistoryReader(snapshot io.Reader) (native.SecretCapability, error) {
	var required native.SecretCapability
	decoder := json.NewDecoder(snapshot)
	if token, err := decoder.Token(); err != nil || token != json.Delim('[') {
		return required, errors.New("invalid state log snapshot")
	}
	for decoder.More() {
		var change struct {
			Table  string
			Column string
			Value  state.SQLiteValue
		}
		if err := decoder.Decode(&change); err != nil {
			return required, errors.New("invalid state log change")
		}
		switch {
		case change.Table == "agent_credentials" && change.Column == "value",
			change.Table == "git_identities" && change.Column == "secret",
			change.Table == "mcp_credentials" && change.Column == "state":
		default:
			continue
		}
		var cell []byte
		switch change.Value.Type {
		case "text":
			var text string
			if json.Unmarshal(change.Value.Data, &text) != nil {
				return required, errors.New("invalid credential log cell")
			}
			cell = []byte(text)
		case "blob":
			if json.Unmarshal(change.Value.Data, &cell) != nil {
				return required, errors.New("invalid credential log cell")
			}
		default:
			continue
		}
		var fields map[string]json.RawMessage
		if json.Unmarshal(cell, &fields) != nil || fields["seal_format"] == nil {
			continue
		}
		var envelope vaultEnvelope
		if json.Unmarshal(cell, &envelope) != nil || envelope.Format != vaultSealFormat || envelope.Revision == 0 {
			return required, errVaultHistoryReader
		}
		capability, err := native.SealedSecretCapability(envelope.Payload)
		if err != nil || required.Version != 0 && required != capability {
			return required, errVaultHistoryReader
		}
		required = capability
	}
	if _, err := decoder.Token(); err != nil {
		return required, errors.New("incomplete state log snapshot")
	}
	return required, nil
}

func (g *Gateway) authorizeVaultHistory(ctx context.Context, peer string, required native.SecretCapability) error {
	if required.Version == 0 {
		return nil
	}
	if verified, _ := ctx.Value(replicaPeerKey{}).(string); verified != peer || !g.MeshPeer(peer) {
		return errVaultHistoryReader
	}
	config, err := mesh.ReadSharingConfig(g.store)
	if err != nil {
		return err
	}
	client, err := g.vaultAuthority(ctx)
	if err != nil {
		return errVaultHistoryReader
	}
	var pin string
	if client != nil {
		fingerprint := client.Pin()
		pin = hex.EncodeToString(fingerprint[:])
	}
	var readers map[string]native.SecretCapability
	if probe := g.vault.probeReaders; probe != nil {
		readers, err = probe(ctx, config, []string{peer}, replicationVersion)
	} else {
		readers, err = mesh.ProbeVaultAuthorityReaders(ctx, config, []string{peer}, replicationVersion, pin)
	}
	if err != nil || readers[peer] != required || !g.MeshPeer(peer) {
		return errVaultHistoryReader
	}
	if client != nil && (client.Reader().SecretCapability != required || client.Reader().Revision != mesh.VaultReaderRevision || client.Serve(ctx, peer) != nil) {
		return errVaultHistoryReader
	}

	return nil
}

func refuseVaultHistory(w http.ResponseWriter, r *http.Request) {
	if event := obs.From(r.Context()); event != nil {
		event.Fail(errVaultHistoryReader)
	}
	w.WriteHeader(http.StatusConflict)
	network.WriteJSON(w, struct {
		Schema int `json:"schema"`
	}{Schema: replicationVersion})
}
