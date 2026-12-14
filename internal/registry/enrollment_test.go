package registry

import (
	"errors"
	"sync"
	"testing"
)

func TestMeshEnrollmentOrdersAutomaticPairingAndRemoval(t *testing.T) {
	store := newStore(t)
	ctx := t.Context()
	if err := store.EnrollOwnMachine("legacy"); err != nil {
		t.Fatal(err)
	}
	if err := store.EnrollMeshPeer(ctx, "legacy", EnrollOnContact); err != nil {
		t.Fatal(err)
	}
	if peer, err := store.Peer("legacy"); err != nil || !peer.Mesh {
		t.Fatalf("contact did not promote the registry peer: %+v %v", peer, err)
	}
	for _, mode := range []MeshEnrollment{EnrollOnContact, EnrollDiscoveredOwner} {
		start := make(chan struct{})
		var group sync.WaitGroup
		group.Go(func() {
			<-start
			if err := store.EnrollMeshPeer(ctx, "legacy", mode); err != nil && !errors.Is(err, ErrPeerRemoved) {
				t.Error(err)
			}
		})
		group.Go(func() {
			<-start
			if err := store.RemovePeer("legacy"); err != nil {
				t.Error(err)
			}
		})
		close(start)
		group.Wait()
		if err := store.EnrollMeshPeer(ctx, "legacy", mode); !errors.Is(err, ErrPeerRemoved) {
			t.Fatalf("automatic enrollment resurrected a removed peer: %v", err)
		}
		if peer, err := store.Peer("legacy"); err != nil || peer.Node != "" {
			t.Fatalf("removed peer still enrolled: %+v %v", peer, err)
		}
		if err := store.EnrollMeshPeer(ctx, "legacy", EnrollOwnerAdd); err != nil {
			t.Fatal(err)
		}
		if peer, err := store.Peer("legacy"); err != nil || !peer.Mesh {
			t.Fatalf("explicit add did not restore membership: %+v %v", peer, err)
		}
	}
}

func TestMeshEnrollmentRollsBackWhenAccountJoinCannotCommit(t *testing.T) {
	store := newStore(t)
	ctx := t.Context()
	if _, err := store.sql.DB.ExecContext(ctx, "CREATE TRIGGER reject_join BEFORE UPDATE OF join_peer ON local_node BEGIN SELECT RAISE(ABORT,'test rejected join'); END"); err != nil {
		t.Fatal(err)
	}
	for _, mode := range []MeshEnrollment{EnrollDiscoveredOwner, EnrollOwnerAdd, EnrollAccountJoin} {
		if err := store.EnrollMeshPeer(ctx, "peer", mode); err == nil {
			t.Fatal("enrollment ignored the join write failure")
		}
		if peer, err := store.Peer("peer"); err != nil || peer.Node != "" {
			t.Fatalf("failed join left an enrolled peer: %+v %v", peer, err)
		}
	}
	var pending string
	if err := store.sql.Reader.QueryRowContext(ctx, "SELECT join_peer FROM local_node WHERE id=1").Scan(&pending); err != nil || pending != "" {
		t.Fatalf("failed enrollment changed the claim gate: %q %v", pending, err)
	}
}
