package mesh

import (
	"context"
	"encoding/json"
	"io"
	"net/http"
	"strings"
	"testing"

	"github.com/olegpustovit/agentpack/internal/native"
)

type vaultProbeTransport func(*http.Request) (*http.Response, error)

func (f vaultProbeTransport) RoundTrip(r *http.Request) (*http.Response, error) { return f(r) }

func TestVaultPeerHelloBindsCapabilityToProbedIdentity(t *testing.T) {
	key := [32]byte{71, 2}
	capability := VaultReaderCapability{SecretCapability: native.MeshSecretCapability(&key, true), ReaderRevision: VaultReaderRevision}
	peer := &Peer{ID: "approved", TailscaleIPs: []string{"100.64.10.2"}}
	const schema = 55
	for _, tc := range []struct {
		name   string
		id     string
		reader *VaultReaderCapability
		ok     bool
	}{
		{"current", "approved", &capability, true},
		{"legacy", "approved", nil, true},
		{"mcp-only", "approved", &VaultReaderCapability{SecretCapability: capability.SecretCapability}, true},
		{"wrong identity", "different", &capability, false},
	} {
		t.Run(tc.name, func(t *testing.T) {
			body, err := json.Marshal(PeerHello{Node: Node{ID: tc.id, Schema: schema}, VaultSecrets: tc.reader})
			if err != nil {
				t.Fatal(err)
			}
			client := &http.Client{Transport: vaultProbeTransport(func(r *http.Request) (*http.Response, error) {
				if r.URL.String() != "http://100.64.10.2:"+Port+"/peer" || r.Method != http.MethodGet {
					t.Fatalf("unexpected probe: %s %s", r.Method, r.URL)
				}
				return &http.Response{StatusCode: http.StatusOK, Body: io.NopCloser(strings.NewReader(string(body)))}, nil
			})}
			got, ok := probePeer(t.Context(), client, peer)
			if ok != tc.ok || ok && (got.Schema != schema || got.ID != peer.ID || (got.VaultSecrets == nil) != (tc.reader == nil)) {
				t.Fatal("unexpected identity or vault capability acceptance")
			}
			if ok && got.VaultSecrets != nil && *got.VaultSecrets != *tc.reader {
				t.Fatal("peer capability did not round-trip")
			}
		})
	}
}

func TestVaultReadinessProbesOnlyAllowedEnrolledPeers(t *testing.T) {
	const schema = 55
	local := native.MeshSecretCapability(&[32]byte{71}, true)
	wrong := native.MeshSecretCapability(&[32]byte{72}, true)
	self := &Peer{ID: "self", UserID: 1}
	status := Status{Self: self, Peer: map[string]*Peer{}}
	for _, id := range []string{"ready", "wrong-roster", "legacy", "mcp-only", "unguarded", "offline", "wrong-key", "wrong-schema", "wrong-id", "disallowed", "non-tailnet", "unenrolled"} {
		status.Peer[id] = &Peer{ID: id, UserID: 1, Online: true, TailscaleIPs: []string{"100.64.10.2"}}
	}
	status.Peer["offline"].Online = false
	status.Peer["disallowed"].UserID = 2
	status.Peer["non-tailnet"].TailscaleIPs = []string{"127.0.0.1"}
	probe := func(_ context.Context, peer *Peer) (Probe, bool) {
		answer := PeerHello{Node: Node{ID: peer.ID, Schema: schema}, VaultSecrets: &VaultReaderCapability{SecretCapability: local, ReaderRevision: VaultReaderRevision}}
		switch peer.ID {
		case "ready":
			answer.VaultSecrets.AuthorityPin = "fake-pin"
			answer.VaultSecrets.Roster = "fake-roster"
		case "wrong-roster":
			answer.VaultSecrets.AuthorityPin = "fake-pin"
			answer.VaultSecrets.Roster = "old-roster"
		case "legacy":
			answer.VaultSecrets = nil
		case "mcp-only":
			answer.VaultSecrets.ReaderRevision = 0
		case "unguarded":
			answer.VaultSecrets.ReaderRevision = 2
		case "wrong-key":
			answer.VaultSecrets.SecretCapability = wrong
		case "wrong-schema":
			answer.Schema++
		case "wrong-id":
			answer.ID = "spoofed"
		default:
			t.Errorf("probed ineligible node %s", peer.ID)
		}
		return Probe{PeerHello: answer}, true
	}
	config := SharingConfig{Enabled: true}
	enrolled := []string{"ready", "wrong-roster", "legacy", "mcp-only", "unguarded", "offline", "wrong-key", "wrong-schema", "wrong-id", "disallowed", "non-tailnet", "absent"}
	verified, err := probeVaultReaders(t.Context(), status, config, enrolled, schema, probe, "", "")
	bound, errBound := probeVaultReaders(t.Context(), status, config, enrolled, schema, probe, "fake-pin", "fake-roster")
	if errBound != nil || len(bound) != 1 || bound["ready"] != local {
		t.Fatalf("authority probe accepted an unbound reader: %v", errBound)
	}
	if err != nil || len(verified) != 3 || verified["ready"] != local || verified["wrong-key"] != wrong {
		t.Fatalf("unexpected verified peer set: %v", err)
	}
	if err := native.CheckSecretWritePreflight(local, []string{"ready"}, verified); err != nil {
		t.Fatal(err)
	}
	for _, id := range enrolled[1:] {
		if err := native.CheckSecretWritePreflight(local, []string{"ready", id}, bound); err == nil {
			t.Errorf("readiness accepted %s", id)
		}
	}
}
