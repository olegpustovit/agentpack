package mesh

import (
	"context"
	"slices"

	"github.com/olegpustovit/agentpack/internal/native"
)

// ProbeVaultReaders starts fresh probes for the requested enrolled nodes.
// A missing response leaves that node absent from the returned capabilities.
func ProbeVaultReaders(ctx context.Context, config SharingConfig, enrolled []string, schema int) (map[string]native.SecretCapability, error) {
	return ProbeVaultAuthorityReaders(ctx, config, enrolled, schema, "")
}

// ProbeVaultAuthorityReaders optionally requires the peer to advertise a
// configured binding to the same pinned authority.
func ProbeVaultAuthorityReaders(ctx context.Context, config SharingConfig, enrolled []string, schema int, pin string) (map[string]native.SecretCapability, error) {
	return probeVaultProvisionedReaders(ctx, config, enrolled, schema, pin, "")
}

func probeVaultProvisionedReaders(ctx context.Context, config SharingConfig, enrolled []string, schema int, pin, roster string) (map[string]native.SecretCapability, error) {
	if !config.Enabled || len(enrolled) == 0 {
		return nil, nil
	}
	status, err := Snapshot(ctx)
	if err != nil {
		return nil, err
	}
	return probeVaultReaders(ctx, status, config, enrolled, schema, ProbePeer, pin, roster)
}

func probeVaultReaders(ctx context.Context, status Status, config SharingConfig, enrolled []string, schema int, probe ProbeFunc, pin string, roster string) (map[string]native.SecretCapability, error) {
	var eligible []*Peer
	for _, peer := range status.Peer {
		if peer != nil && peer.Online && slices.Contains(enrolled, peer.ID) && AllowedPeer(status.Self, peer, config) && Address(peer) != "" {
			eligible = append(eligible, peer)
		}
	}
	probed, err := probePeers(ctx, eligible, probe)
	if err != nil {
		return nil, err
	}
	verified := make(map[string]native.SecretCapability, len(probed))
	for id, answer := range probed {
		if answer.ID == id && answer.Schema == schema && answer.VaultSecrets != nil && answer.VaultSecrets.ReaderRevision == VaultReaderRevision && (pin == "" || answer.VaultSecrets.AuthorityPin == pin) && (roster == "" || answer.VaultSecrets.Roster == roster) {
			verified[id] = answer.VaultSecrets.SecretCapability
		}
	}
	return verified, nil
}
