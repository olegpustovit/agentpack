package gateway

import (
	"net/http"
	"time"

	"github.com/olegpustovit/agentpack/internal/gateway/mesh"
	"github.com/olegpustovit/agentpack/internal/gateway/projectartifacts"
	"github.com/olegpustovit/agentpack/internal/network"
)

type replicaPeerKey struct{}

const replicationPrefix = "/api/library/replication/"

type replicaContact struct {
	Reachable   bool      `json:"reachable"`
	At          time.Time `json:"at"`
	LastSuccess time.Time `json:"last_sync,omitzero"`
	Error       string    `json:"error,omitempty"`
	NeedsUpdate bool      `json:"needs_update,omitempty"`
	NeedsTrust  bool      `json:"needs_trust,omitempty"`
	Schema      int       `json:"schema_version,omitempty"`
	Version     int64     `json:"version,omitempty"`
	Lag         int64     `json:"lag,omitempty"`
}

func (g *Gateway) replicationChanged() {
	g.emitEvent(eventMessage{Topic: "replication"})
}

func (g *Gateway) registerRegistryReplication(mux routeRegistrar) {
	store := g.options.Library.Store
	if store == nil {
		return
	}
	mux.HandleFunc(vaultReadinessRoute, g.serveVaultReadiness)
	mux.HandleFunc("GET "+replicationPrefix+"peers", func(w http.ResponseWriter, r *http.Request) {
		peers, err := store.ListPeers()
		contacts := map[string]replicaContact{}
		g.replicaStatus.Range(func(key, value any) bool { contacts[key.(string)] = value.(replicaContact); return true })
		projectartifacts.WriteLibraryResponse(w, struct {
			Peers    any                       `json:"peers"`
			Contacts map[string]replicaContact `json:"contacts"`
		}{peers, contacts}, err)
	})
	mux.HandleFunc("POST "+replicationPrefix+"peers", func(w http.ResponseWriter, r *http.Request) {
		var input struct {
			Peer string `json:"peer"`
		}
		if !network.ReadJSON(w, r, &input) {
			return
		}
		allowed, err := mesh.EnrollAllowedPeer(r.Context(), g.store, store, input.Peer)
		if !allowed {
			if err != nil {
				projectartifacts.WriteLibraryResponse(w, nil, err)
			} else {
				http.Error(w, "choose an allowed Tailscale peer", http.StatusBadRequest)
			}
			return
		}
		if err == nil {
			g.replicationChanged()
		}
		projectartifacts.WriteLibraryResponse(w, map[string]bool{"enrolled": err == nil}, err)
	})
	mux.HandleFunc("DELETE "+replicationPrefix+"peers/{peer}", func(w http.ResponseWriter, r *http.Request) {
		err := store.RemoveMeshPeer(r.Context(), r.PathValue("peer"))
		if err == nil {
			g.emitEvent(eventMessage{Topic: "replication"})
		}
		g.replicaStatus.Delete(r.PathValue("peer"))
		projectartifacts.WriteLibraryResponse(w, map[string]bool{"removed": err == nil}, err)
	})
	mux.HandleFunc("POST "+replicationPrefix+"sync", func(w http.ResponseWriter, r *http.Request) {
		var input struct {
			Peer string `json:"peer"`
		}
		if !network.ReadJSON(w, r, &input) {
			return
		}
		if !g.MeshPeer(input.Peer) {
			http.Error(w, "state peer is not enrolled for mesh sync", http.StatusBadRequest)
			return
		}
		g.wakeStatePeer(input.Peer)
		network.WriteJSON(w, map[string]bool{"synced": true})
	})
}
