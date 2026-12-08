package state

import (
	"context"
	"database/sql"
	"errors"
)

// The Main assignment and its handoff intent commit together. Writer is the
// original Main to contact if Crew has never published an authority row.
type crewHandoff struct {
	Node        string `json:"node"`
	Epoch       int64  `json:"epoch"`
	Writer      string `json:"writer"`
	WriterEpoch int64  `json:"writer_epoch"`
}

func (h crewHandoff) matches(node string, epoch int64) bool {
	return node != "" && h.Node == node && h.Epoch == epoch
}

func readCrewHandoff(ctx context.Context, db crewQueryer) (crewHandoff, error) {
	var h crewHandoff
	err := scanCrewJSON(db.QueryRowContext(ctx, "SELECT value FROM mesh_settings WHERE key='crew_handoff'"), &h)
	if errors.Is(err, ErrCrewNotFound) {
		err = nil
	}
	return h, err
}

type CrewHandoffRequest struct {
	WriterEpoch int64 `json:"crew_epoch"`
	MainEpoch   int64 `json:"crew_main_epoch"`
	ReleaseRev  int64 `json:"crew_release_rev,omitempty"`
}

// PendingCrewHandoff runs after pulling the writer so a claim acknowledges an
// ingested release, including the final position of the writer's Crew data.
func (s *Store) PendingCrewHandoff(ctx context.Context, peer string) (CrewHandoffRequest, error) {
	var request CrewHandoffRequest
	err := Transaction(ctx, s.Reader, func(tx *sql.Tx) error {
		local, main, epoch, released, err := crewMain(ctx, tx)
		if err != nil || local != main || local == peer || released {
			return err
		}
		a, err := readCrewAuthority(ctx, tx)
		if err != nil {
			return err
		}
		if a.Rev != 0 && (a.NodeID != peer || a.Epoch >= epoch) {
			return nil
		}
		h, err := readCrewHandoff(ctx, tx)
		if err != nil || !h.matches(local, epoch) {
			return err
		}
		if a.Rev == 0 {
			a.NodeID, a.Epoch = h.Writer, h.WriterEpoch
		}
		if a.NodeID != peer || a.Epoch <= 0 || a.Epoch >= epoch {
			return nil
		}
		if a.ReleasedTo != local || a.ReleaseEpoch != epoch && a.ReleaseEpoch != 0 {
			request = CrewHandoffRequest{WriterEpoch: a.Epoch, MainEpoch: epoch}
			return nil
		}
		position, err := originPosition(ctx, tx, a.ReleaseOrigin)
		if err != nil {
			return err
		}
		if position >= a.ReleaseWatermark && a.ReleaseWatermark > 0 {
			request = CrewHandoffRequest{WriterEpoch: a.Epoch, MainEpoch: epoch, ReleaseRev: a.Rev}
		}
		return nil
	})
	return request, err
}

// HandoffCrewAuthority serializes releases, redirects and claims at the writer.
// A successor can write only after the writer commits its claim and it replicates.
func (s *Store) HandoffCrewAuthority(ctx context.Context, successor string, request CrewHandoffRequest) (CrewAuthority, error) {
	var a CrewAuthority
	err := Transaction(ctx, s.DB, func(tx *sql.Tx) error {
		local, main, epoch, _, err := crewMain(ctx, tx)
		if err != nil {
			return err
		}
		h, err := readCrewHandoff(ctx, tx)
		if err != nil {
			return err
		}
		if main != successor || successor == local || !h.matches(successor, epoch) || request.MainEpoch != epoch || request.WriterEpoch <= 0 || request.WriterEpoch >= epoch {
			return ErrCrewUnavailable
		}
		a, err = readCrewAuthority(ctx, tx)
		if err != nil {
			return err
		}
		if a.Rev == 0 {
			a.NodeID, a.Epoch = h.Writer, h.WriterEpoch
		}
		if a.NodeID != local || a.Epoch != request.WriterEpoch {
			return ErrCrewUnavailable
		}
		if request.ReleaseRev != 0 {
			if a.Rev != request.ReleaseRev || a.ReleasedTo != successor || a.ReleaseEpoch != epoch && a.ReleaseEpoch != 0 {
				return ErrCrewUnavailable
			}
			a = CrewAuthority{NodeID: successor, Epoch: epoch, Rev: a.Rev + 1}
		} else {
			if a.ReleasedTo == successor && (a.ReleaseEpoch == epoch || a.ReleaseEpoch == 0) {
				return nil
			}
			if a.ReleasedTo == "" {
				if err := tx.QueryRowContext(ctx, "SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1 FROM sync_meta WHERE id=1").Scan(&a.ReleaseOrigin, &a.ReleaseWatermark); err != nil {
					return err
				}
			} else if a.ReleaseEpoch == 0 || a.ReleaseEpoch > epoch {
				// A legacy release could have been claimed independently on the successor.
				return ErrCrewUnavailable
			}
			a.ReleasedTo, a.ReleaseEpoch = successor, epoch
			a.Rev++
		}
		return crewJSON(ctx, tx, a, "INSERT INTO crew_authority(id,state) VALUES(1,?) ON CONFLICT(id) DO UPDATE SET state=excluded.state")
	})
	return a, err
}
