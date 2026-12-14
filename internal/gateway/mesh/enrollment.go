package mesh

import (
	"context"
	"errors"
	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/registry"
	"github.com/olegpustovit/agentpack/internal/state"
)

// Enrolled reports whether the peer can use replication endpoints. State transport requires mesh enrollment.
func Enrolled(store *registry.Store, id string, stateTransport bool) bool {
	if store == nil || id == "" {
		return false
	}
	peer, _ := store.Peer(id)
	if stateTransport {
		return peer.Mesh
	}
	return peer.Node != ""
}

// EnrollContact pairs only a listener-verified peer. A removed peer stays removed.
func EnrollContact(ctx context.Context, library *registry.Store, peer string, changed func()) bool {
	if Enrolled(library, peer, true) {
		return true
	}
	if err := library.EnrollMeshPeer(ctx, peer, registry.EnrollOnContact); err != nil {
		if event := obs.From(ctx); event != nil && !errors.Is(err, registry.ErrPeerRemoved) {
			event.Fail(err)
		}
		return false
	}
	changed()
	return true
}

// EnrollDiscovered pairs allowed peers and starts an account join only for a claimed peer.
func EnrollDiscovered(ctx context.Context, library *registry.Store, discovered []Node, changed func()) {
	if library == nil {
		return
	}
	for _, node := range discovered {
		if Enrolled(library, node.ID, true) {
			continue
		}
		mode := registry.EnrollOnContact
		if node.Claimed {
			mode = registry.EnrollDiscoveredOwner
		}
		if err := library.EnrollMeshPeer(ctx, node.ID, mode); err == nil {
			changed()
		} else if !errors.Is(err, registry.ErrPeerRemoved) {
			_, event := obs.Start(ctx, "mesh", "auto_enroll")
			event.Fail(err)
			event.End()
		}
	}
}

// EnrollAllowedPeer enrolls the peer selected by the owner after checking current tailnet policy.
func EnrollAllowedPeer(ctx context.Context, store *state.Store, library *registry.Store, node string) (allowed bool, err error) {
	config, err := ReadSharingConfig(store)
	if err != nil || !config.Enabled {
		return false, errors.New("tailnet sharing is disabled")
	}
	status, err := Snapshot(ctx)
	if err != nil {
		return false, err
	}
	for _, peer := range status.Peer {
		if peer != nil && peer.ID == node && AllowedPeer(status.Self, peer, config) {
			return true, library.EnrollMeshPeer(ctx, node, registry.EnrollOwnerAdd)
		}
	}
	return false, nil
}
