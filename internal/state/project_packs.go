package state

import (
	"context"
	"database/sql"
	"errors"
)

type ProjectPack struct {
	Key, Location, AgentpackID, Name string
}

func (s *Store) ProjectPack(ctx context.Context, key string) (ProjectPack, error) {
	pack := ProjectPack{Key: key}
	err := s.Reader.QueryRowContext(ctx, "SELECT location,agentpack_id,name FROM project_packs WHERE key=?", key).Scan(&pack.Location, &pack.AgentpackID, &pack.Name)
	if errors.Is(err, sql.ErrNoRows) {
		err = nil
	}
	return pack, err
}

func (s *Store) PutProjectPack(ctx context.Context, pack ProjectPack) error {
	return putProjectPack(ctx, s.DB, pack)
}

func putProjectPack(ctx context.Context, db execer, pack ProjectPack) error {
	_, err := db.ExecContext(ctx, `INSERT INTO project_packs(key,location,agentpack_id,name) VALUES(?,?,?,?)
 ON CONFLICT(key) DO UPDATE SET location=excluded.location,agentpack_id=excluded.agentpack_id,name=excluded.name
 WHERE location<>excluded.location OR agentpack_id<>excluded.agentpack_id OR name<>excluded.name`,
		pack.Key, pack.Location, pack.AgentpackID, pack.Name)
	return err
}

func (s *Store) ProjectPacks(ctx context.Context) ([]ProjectPack, error) {
	rows, err := s.Reader.QueryContext(ctx, "SELECT key,location,agentpack_id,name FROM project_packs")
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	var packs []ProjectPack
	for rows.Next() {
		var pack ProjectPack
		if err := rows.Scan(&pack.Key, &pack.Location, &pack.AgentpackID, &pack.Name); err != nil {
			return nil, err
		}
		packs = append(packs, pack)
	}
	return packs, rows.Err()
}

// PromoteProjectPack publishes the origin as the canonical key and retires the local key.
func (s *Store) PromoteProjectPack(ctx context.Context, old string, pack ProjectPack) error {
	tx, err := s.DB.BeginTx(ctx, nil)
	if err != nil {
		return err
	}
	defer tx.Rollback()
	if err := putProjectPack(ctx, tx, pack); err != nil {
		return err
	}
	if _, err := tx.ExecContext(ctx, "DELETE FROM project_packs WHERE key=?", old); err != nil {
		return err
	}
	return tx.Commit()
}

// CommitPackEject records a receipt in the same transaction as the location change.
func (s *Store) CommitPackEject(ctx context.Context, pack ProjectPack, token string) error {
	tx, err := s.DB.BeginTx(ctx, nil)
	if err != nil {
		return err
	}
	defer tx.Rollback()
	result, err := tx.ExecContext(ctx, "UPDATE project_packs SET location='repo' WHERE key=? AND agentpack_id=? AND location='agentpack'", pack.Key, pack.AgentpackID)
	if err != nil {
		return err
	}
	if n, err := result.RowsAffected(); err != nil || n != 1 {
		return errors.Join(err, errors.New("project pack location changed"))
	}
	if _, err := tx.ExecContext(ctx, "INSERT INTO node_settings(node_id,key,value) VALUES ("+LocalNodeSQL+",?, 'committed')", "pack-eject:"+token); err != nil {
		return err
	}
	return tx.Commit()
}

func (s *Store) PackEjectCommitted(ctx context.Context, token string) (bool, error) {
	var committed bool
	err := s.Reader.QueryRowContext(ctx, "SELECT EXISTS(SELECT 1 FROM node_settings WHERE node_id="+LocalNodeSQL+" AND key=?)", "pack-eject:"+token).Scan(&committed)
	return committed, err
}

func (s *Store) ClearPackEjectReceipt(ctx context.Context, token string) error {
	_, err := s.DB.ExecContext(ctx, "DELETE FROM node_settings WHERE node_id="+LocalNodeSQL+" AND key=?", "pack-eject:"+token)
	return err
}
