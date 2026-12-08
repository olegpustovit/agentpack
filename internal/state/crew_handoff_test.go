package state

import (
	"bytes"
	"errors"
	"testing"
)

func TestCrewHandoffRedirectAndClaim(t *testing.T) {
	ctx := t.Context()
	a, agent, _ := crewFixture(t)
	incumbent, err := a.NodeID(ctx)
	crewOK(t, err)
	peer := func(node string) (*Store, string, int64) {
		t.Helper()
		home := t.TempDir()
		s, err := Open(home)
		crewOK(t, err)
		t.Cleanup(func() { crewOK(t, s.Close()) })
		crewOK(t, s.BindNode(ctx, node))
		return s, home, replicateCrew(t, a, s, 0)
	}
	b, homeB, cursorB := peer("b")
	c, homeC, cursorC := peer("c")
	switchMain := func(s *Store, home string) {
		t.Helper()
		roles, err := s.Main(ctx)
		crewOK(t, err)
		crewOK(t, s.SetMain(ctx, roles, home))
	}
	pending := func(s *Store, writer string) CrewHandoffRequest {
		t.Helper()
		req, err := s.PendingCrewHandoff(ctx, writer)
		crewOK(t, err)
		return req
	}
	switchMain(b, homeB)
	toB := pending(b, incumbent)
	if _, err := a.HandoffCrewAuthority(ctx, "b", toB); !errors.Is(err, ErrCrewUnavailable) {
		t.Fatalf("unreplicated switch released the writer: %v", err)
	}
	agent, err = a.SaveCrewAgent(ctx, "owner-a", agent)
	crewOK(t, err)
	bToA := replicateCrew(t, b, a, 0)
	releaseB, err := a.HandoffCrewAuthority(ctx, "b", toB)
	crewOK(t, err)
	if releaseB.ReleaseWatermark <= 0 {
		t.Fatalf("missing release watermark: %+v", releaseB)
	}
	if _, err := a.SaveCrewAgent(ctx, "owner-a", agent); !errors.Is(err, ErrCrewUnavailable) {
		t.Fatalf("incumbent wrote after release: %v", err)
	}
	cursorB = replicateCrew(t, a, b, cursorB)
	claimB := pending(b, incumbent)
	if claimB.ReleaseRev != releaseB.Rev {
		t.Fatalf("missing claim acknowledgment: %+v", claimB)
	}
	if _, err := b.ClaimCrewAuthority(ctx, 2); !errors.Is(err, ErrCrewUnavailable) {
		t.Fatalf("tentative release let B write: %v", err)
	}
	// C commits its competing switch from the same epoch. The later intent wins
	// while B still holds a stale local copy of its release.
	var clock int64
	crewOK(t, b.Reader.QueryRow("SELECT hlc FROM sync_meta WHERE id=1").Scan(&clock))
	_, err = c.DB.Exec("UPDATE sync_meta SET hlc=max(hlc,?) WHERE id=1", clock)
	crewOK(t, err)
	switchMain(c, homeC)
	toC := pending(c, incumbent)
	replicateCrew(t, c, a, 0)
	releaseC, err := a.HandoffCrewAuthority(ctx, "c", toC)
	crewOK(t, err)
	if releaseC.ReleasedTo != "c" || releaseC.ReleaseWatermark != releaseB.ReleaseWatermark || !bytes.Equal(releaseC.ReleaseOrigin, releaseB.ReleaseOrigin) {
		t.Fatalf("redirect changed the writer watermark: %+v -> %+v", releaseB, releaseC)
	}
	if _, err := a.HandoffCrewAuthority(ctx, "b", claimB); !errors.Is(err, ErrCrewUnavailable) {
		t.Fatalf("stale claim took back a redirected release: %v", err)
	}
	cursorC = replicateCrew(t, a, c, cursorC)
	_, err = c.DB.Exec("UPDATE peer_positions SET seq=? WHERE origin=?", releaseC.ReleaseWatermark-1, releaseC.ReleaseOrigin)
	crewOK(t, err)
	if got := pending(c, incumbent); got.WriterEpoch != 0 {
		t.Fatalf("claim before ingesting watermark: %+v", got)
	}
	_, err = c.DB.Exec("UPDATE peer_positions SET seq=? WHERE origin=?", cursorC, releaseC.ReleaseOrigin)
	crewOK(t, err)
	claimC := pending(c, incumbent)
	granted, err := a.HandoffCrewAuthority(ctx, "c", claimC)
	crewOK(t, err)
	if granted.NodeID != "c" || granted.Epoch != 2 || granted.ReleasedTo != "" {
		t.Fatalf("invalid committed claim: %+v", granted)
	}
	replicateCrew(t, a, c, cursorC)
	if _, err := c.ClaimCrewAuthority(ctx, 2); err != nil {
		roles, _ := c.Main(ctx)
		authority, _ := c.CrewAuthority(ctx)
		t.Fatalf("C claim: %v, roles %+v, authority %+v", err, roles, authority)
	}
	_, err = c.SaveCrewAgent(ctx, "owner-a", agent)
	crewOK(t, err)
	cToB := replicateCrew(t, c, b, 0)
	switchMain(b, homeB)
	replicateCrew(t, b, a, bToA)
	if _, err := a.HandoffCrewAuthority(ctx, "b", CrewHandoffRequest{WriterEpoch: 1, MainEpoch: 3}); !errors.Is(err, ErrCrewUnavailable) {
		t.Fatalf("redirected a completed claim: %v", err)
	}
	// The next switch follows the committed claim, even when its intended
	// successor learns the previous claim after starting the switch.
	replicateCrew(t, a, b, cursorB)
	replicateCrew(t, c, b, cToB)
	if request := pending(b, "c"); request.WriterEpoch != 2 || request.MainEpoch != 3 || request.ReleaseRev != 0 {
		t.Fatalf("retry did not follow the new writer: %+v", request)
	}
}
