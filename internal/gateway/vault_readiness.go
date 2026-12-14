package gateway

import (
	"context"
	"errors"
	"net/http"
	"slices"
	"time"

	"github.com/olegpustovit/agentpack/internal/gateway/mesh"
	"github.com/olegpustovit/agentpack/internal/native"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/obs"
)

const vaultReadinessRoute = "GET " + replicationPrefix + "vault-readiness"

func (g *Gateway) vaultReadCapability() (native.SecretCapability, error) {
	if !g.options.StageVaultReadiness {
		return native.SecretCapability{}, errors.New("vault readiness staging is disabled")
	}
	key, err := native.LoadMeshSecretKey(g.options.Home)
	if err != nil {
		return native.SecretCapability{}, err
	}
	defer clear(key[:])
	return native.MeshSecretCapability(key, true), nil
}

func (g *Gateway) vaultMeshPeers(ctx context.Context) ([]string, error) {
	self, err := g.store.NodeID(ctx)
	if err != nil {
		return nil, err
	}
	peers, err := g.options.Library.Store.ListPeers()
	if err != nil {
		return nil, err
	}
	var enrolled []string
	for _, peer := range peers {
		if peer.Mesh && peer.Node != self {
			enrolled = append(enrolled, peer.Node)
		}
	}
	return enrolled, nil
}

// checkVaultReadiness is advisory. Local registry snapshots cannot prevent a
// different gateway from enrolling a new peer after it answers a probe.
func (g *Gateway) checkVaultReadiness(ctx context.Context, probe func(context.Context, mesh.SharingConfig, []string, int) (map[string]native.SecretCapability, error)) error {
	local, err := g.vaultReadCapability()
	if err != nil {
		return err
	}
	enrolled, err := g.vaultMeshPeers(ctx)
	if err != nil {
		return err
	}
	config, err := mesh.ReadSharingConfig(g.store)
	if err != nil {
		return err
	}
	verified, err := probe(ctx, config, enrolled, replicationVersion)
	if err != nil {
		return err
	}
	current, err := g.vaultMeshPeers(ctx)
	if err != nil {
		return err
	}
	if !slices.Equal(enrolled, current) {
		return errors.New("local mesh enrollment changed during the vault readiness check")
	}
	currentLocal, err := g.vaultReadCapability()
	if err != nil {
		return err
	}
	if currentLocal != local {
		return errors.New("local vault key changed during the vault readiness check")
	}
	return native.CheckSecretWritePreflight(local, enrolled, verified)
}

func (g *Gateway) serveVaultReadiness(w http.ResponseWriter, r *http.Request) {
	if !g.options.StageVaultReadiness {
		http.NotFound(w, r)
		return
	}
	ctx, cancel := context.WithTimeout(r.Context(), 8*time.Second)
	defer cancel()
	w.Header().Set("Cache-Control", "no-store")
	authority, err := g.vaultAuthority(ctx)
	configured := err == nil && authority != nil
	if err == nil {
		err = g.checkVaultReadiness(ctx, mesh.ProbeVaultReaders)
	}
	if err != nil {
		if event := obs.From(ctx); event != nil {
			event.Fail(err)
		}
		network.WriteJSON(w, map[string]any{"readers_ready": false, "sealed_writes_enabled": configured, "reason": err.Error()})
		return
	}
	network.WriteJSON(w, map[string]bool{"readers_ready": true, "sealed_writes_enabled": configured})
}
