package state

import (
	"context"
	"database/sql"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"strings"
)

type MainState struct {
	MainNode    string
	ArchiveNode string
	MainName    string
	ArchivePath string
	ArchiveName string
	// Epoch rises with every Main switch; Released means this machine handed the current epoch over.
	Epoch    int64
	Released bool
}

// ActsAsMain reports whether local may do Main-only work (MCP refresh, push): it holds the role
// and has not released its epoch to a successor whose row has not replicated yet.
func (m MainState) ActsAsMain(local string) bool {
	return local != "" && m.MainNode == local && !m.Released
}

const mainEpochSQL = `coalesce((SELECT CAST(value AS INTEGER) FROM mesh_settings WHERE key='main_epoch'),0)`

func (s *Store) Main(ctx context.Context) (MainState, error) {
	var result MainState
	err := s.Reader.QueryRowContext(ctx, `SELECT
 coalesce((SELECT value FROM mesh_settings WHERE key='main_node'),''),
 coalesce((SELECT value FROM mesh_settings WHERE key='archive_node'),''),
 `+mainEpochSQL+`,
 EXISTS(SELECT 1 FROM main_release WHERE epoch>=`+mainEpochSQL+`)`).Scan(&result.MainNode, &result.ArchiveNode, &result.Epoch, &result.Released)
	if err != nil {
		return result, err
	}
	err = s.Reader.QueryRowContext(ctx, `SELECT
 coalesce((SELECT name FROM mesh_nodes WHERE node_id=? AND name<>''),?),
 coalesce((SELECT name FROM mesh_nodes WHERE node_id=? AND name<>''),?),
 coalesce((SELECT value FROM node_settings WHERE node_id=? AND key='archive_path'),'$AGENTPACK_HOME/archive.db')`,
		result.MainNode, result.MainNode, result.ArchiveNode, result.ArchiveNode, result.ArchiveNode).Scan(&result.MainName, &result.ArchiveName, &result.ArchivePath)
	return result, err
}

var ErrMainChanged = errors.New("main or archive gateway changed; review the current roles before trying again")

// SetMain compares the role shown by the CLI before committing its confirmed switch.
func (s *Store) SetMain(ctx context.Context, expected MainState, home string) error {
	path, err := filepath.Abs(filepath.Join(home, "archive.db"))
	if err != nil {
		return err
	}
	name, err := os.Hostname()
	if err != nil {
		return err
	}
	site, err := s.SiteID(ctx)
	if err != nil {
		return err
	}
	return Transaction(ctx, s.DB, func(tx *sql.Tx) error {
		var main, archive, local string
		var epoch int64
		if err := tx.QueryRowContext(ctx, "SELECT coalesce((SELECT value FROM mesh_settings WHERE key='main_node'),''),coalesce((SELECT value FROM mesh_settings WHERE key='archive_node'),''),"+mainEpochSQL+",node_id FROM local_node WHERE id=1").Scan(&main, &archive, &epoch, &local); err != nil {
			return err
		}
		if main != expected.MainNode || archive != expected.ArchiveNode || epoch != expected.Epoch {
			return ErrMainChanged
		}
		if _, err := tx.ExecContext(ctx, `INSERT INTO node_settings(node_id,key,value) VALUES (?,'archive_path',?)
 ON CONFLICT(node_id,key) DO UPDATE SET value=excluded.value WHERE value<>excluded.value`, local, path); err != nil {
			return err
		}
		if err := upsertLocalNode(ctx, tx, name, site, ""); err != nil {
			return err
		}
		if main == local {
			return nil
		}
		if _, err := tx.ExecContext(ctx, "INSERT INTO mesh_settings(key,value) VALUES ('main_node',?),('main_epoch',?) ON CONFLICT(key) DO UPDATE SET value=excluded.value", local, fmt.Sprint(epoch+1)); err != nil {
			return err
		}
		if main == "" && archive == "" {
			_, err := tx.ExecContext(ctx, "INSERT INTO mesh_settings(key,value) VALUES ('archive_node',?) ON CONFLICT(key) DO UPDATE SET value=excluded.value", local)
			return err
		}
		return nil
	})
}

// MainAtEpoch recovers a known assignment when a handoff started before Crew was activated.
func (s *Store) MainAtEpoch(ctx context.Context, epoch int64) (string, error) {
	return mainAtEpoch(ctx, s.Reader, epoch)
}

func mainAtEpoch(ctx context.Context, db crewQueryer, epoch int64) (string, error) {
	var node string
	err := db.QueryRowContext(ctx, `SELECT coalesce((SELECT assignment.value FROM sync_log e
 JOIN sync_log assignment ON assignment.batch=e.batch AND assignment."table"='mesh_settings'
 AND assignment.pk=CAST(json_array('main_node') AS BLOB) AND assignment."column"='value'
 WHERE e."table"='mesh_settings' AND e.pk=CAST(json_array('main_epoch') AS BLOB)
 AND e."column"='value' AND e.value=? ORDER BY e.hlc DESC,e.node DESC LIMIT 1),'')`, fmt.Sprint(epoch)).Scan(&node)
	return node, err
}

// ReleaseCrewAuthority fences the old writer and commits its final origin position.
func (s *Store) ReleaseCrewAuthority(ctx context.Context, epoch int64, successor string) (CrewAuthority, error) {
	var a CrewAuthority
	err := Transaction(ctx, s.DB, func(tx *sql.Tx) error {
		var err error
		a, err = releaseCrewAuthority(ctx, tx, epoch, successor)
		return err
	})
	return a, err
}

func releaseCrewAuthority(ctx context.Context, tx *sql.Tx, epoch int64, successor string) (CrewAuthority, error) {
	local, main, mainEpoch, _, err := crewMain(ctx, tx)
	if err != nil {
		return CrewAuthority{}, err
	}
	a, err := readCrewAuthority(ctx, tx)
	if err != nil {
		return a, err
	}
	if successor == "" || successor == local || epoch <= 0 {
		return a, ErrCrewUnavailable
	}
	if a.Rev == 0 {
		// Match a recorded incumbent even if the switch replicated before its first Crew write.
		if main != local || mainEpoch != epoch {
			incumbent, err := mainAtEpoch(ctx, tx, epoch)
			if err != nil {
				return a, err
			}
			if incumbent != local || main != successor || mainEpoch <= epoch {
				return a, ErrCrewUnavailable
			}
		}
		a.NodeID, a.Epoch = local, epoch
	}
	if a.NodeID != local || a.Epoch != epoch {
		return a, ErrCrewUnavailable
	}
	if a.ReleasedTo == successor {
		return a, nil
	}
	if a.ReleasedTo != "" || mainEpoch > epoch && main != successor {
		return a, ErrCrewUnavailable
	}
	if err := tx.QueryRowContext(ctx, "SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1 FROM sync_meta WHERE id=1").Scan(&a.ReleaseOrigin, &a.ReleaseWatermark); err != nil {
		return a, err
	}
	a.ReleasedTo = successor
	a.Rev++
	return a, crewJSON(ctx, tx, a, "INSERT INTO crew_authority(id,state) VALUES(1,?) ON CONFLICT(id) DO UPDATE SET state=excluded.state")
}

// ReleaseMain records that this machine hands Main epoch over to a successor. It reports false when
// this machine is not Main, and ErrMainChanged when the epoch moved on.
func (s *Store) ReleaseMain(ctx context.Context, epoch int64) (bool, error) {
	released := false
	err := Transaction(ctx, s.DB, func(tx *sql.Tx) error {
		var main, local string
		var current int64
		if err := tx.QueryRowContext(ctx, "SELECT coalesce((SELECT value FROM mesh_settings WHERE key='main_node'),''),"+mainEpochSQL+",node_id FROM local_node WHERE id=1").Scan(&main, &current, &local); err != nil {
			return err
		}
		if main != local {
			return nil
		}
		if current != epoch {
			return ErrMainChanged
		}
		released = true
		_, err := tx.ExecContext(ctx, "INSERT OR IGNORE INTO main_release(epoch) VALUES (?)", epoch)
		return err
	})
	return released, err
}

func (s *Store) ArchiveReady(ctx context.Context, home string, empty bool) error {
	roles, err := s.Main(ctx)
	if err != nil {
		return err
	}
	local, err := s.NodeID(ctx)
	if err != nil {
		return err
	}
	if roles.MainNode != local {
		return errors.New("run archive-ready on the main gateway")
	}
	if !empty {
		if err := VerifyArchive(home); err != nil {
			return err
		}
	}
	return Transaction(ctx, s.DB, func(tx *sql.Tx) error {
		var main string
		if err := tx.QueryRowContext(ctx, "SELECT value FROM mesh_settings WHERE key='main_node'").Scan(&main); err != nil {
			return err
		}
		if main != local {
			return ErrMainChanged
		}
		if empty {
			var archived bool
			if err := tx.QueryRowContext(ctx, "SELECT EXISTS(SELECT 1 FROM sessions WHERE archived_at>0)").Scan(&archived); err != nil {
				return err
			}
			if archived {
				return errors.New("cannot use --empty while archived sessions exist")
			}
			archive, err := OpenArchive(home)
			if err != nil {
				return err
			}
			if err := archive.Close(); err != nil {
				return err
			}
		}
		archive, err := ReadArchive(home)
		if err != nil {
			return err
		}
		defer archive.Close()
		rows, err := tx.QueryContext(ctx, "SELECT id,archived_seq FROM sessions WHERE archived_at>0 ORDER BY id")
		if err != nil {
			return err
		}
		defer rows.Close()
		var short []string
		for rows.Next() {
			var id string
			var want, have int64
			if err := rows.Scan(&id, &want); err != nil {
				return err
			}
			if err := archive.QueryRowContext(ctx, "SELECT coalesce(max(seq),0) FROM conversation_events WHERE session_id=?", id).Scan(&have); err != nil {
				return err
			}
			if have < want {
				short = append(short, fmt.Sprintf("%s (%d of %d)", id, have, want))
			}
		}
		if err := rows.Err(); err != nil {
			return err
		}
		if len(short) > 0 {
			return fmt.Errorf("archive history is incomplete for %s", strings.Join(short, ", "))
		}
		_, err = tx.ExecContext(ctx, "INSERT INTO mesh_settings(key,value) VALUES ('archive_node',?) ON CONFLICT(key) DO UPDATE SET value=excluded.value", local)
		return err
	})
}
