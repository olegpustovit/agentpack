package state

import (
	"context"
	"database/sql"
	"encoding/json"
	"errors"

	"github.com/olegpustovit/agentpack/internal/manifest"
)

func readAppConfig(row *sql.Row) (manifest.AppConfig, error) {
	config := manifest.AppConfig{Apps: map[string]manifest.AppSpec{}, Env: map[string]manifest.AppEnv{}}
	var spec string
	if err := row.Scan(&spec); err != nil {
		if errors.Is(err, sql.ErrNoRows) {
			return config, nil
		}
		return config, err
	}
	err := json.Unmarshal([]byte(spec), &config)
	if config.Apps == nil {
		config.Apps = map[string]manifest.AppSpec{}
	}
	if config.Env == nil {
		config.Env = map[string]manifest.AppEnv{}
	}
	return config, err
}

func (s *Store) ProjectAppConfig(ctx context.Context, key string) (manifest.AppConfig, error) {
	return readAppConfig(s.Reader.QueryRowContext(ctx, "SELECT spec FROM project_app_configs WHERE project_key=?", key))
}

func putProjectAppConfig(ctx context.Context, db execer, key string, config manifest.AppConfig) error {
	if err := config.Validate(); err != nil {
		return err
	}
	data, err := json.Marshal(config)
	if err != nil {
		return err
	}
	_, err = db.ExecContext(ctx, "INSERT INTO project_app_configs(project_key,spec) VALUES (?,?) ON CONFLICT(project_key) DO UPDATE SET spec=excluded.spec WHERE spec<>excluded.spec", key, string(data))
	return err
}

func (s *Store) EditProjectAppConfig(ctx context.Context, key string, change func(*manifest.AppConfig) error) error {
	tx, err := s.DB.BeginTx(ctx, nil)
	if err != nil {
		return err
	}
	defer tx.Rollback()
	config, err := readAppConfig(tx.QueryRowContext(ctx, "SELECT spec FROM project_app_configs WHERE project_key=?", key))
	if err != nil {
		return err
	}
	if err := change(&config); err != nil {
		return err
	}
	if err := putProjectAppConfig(ctx, tx, key, config); err != nil {
		return err
	}
	return tx.Commit()
}

func (s *Store) PutProjectPackWithApps(ctx context.Context, pack ProjectPack, config manifest.AppConfig) error {
	tx, err := s.DB.BeginTx(ctx, nil)
	if err != nil {
		return err
	}
	defer tx.Rollback()
	if err := putProjectPack(ctx, tx, pack); err != nil {
		return err
	}
	if err := putProjectAppConfig(ctx, tx, pack.Key, config); err != nil {
		return err
	}
	return tx.Commit()
}

func (s *Store) ProjectAppBindings(ctx context.Context, key, account string) (map[string]string, error) {
	rows, err := s.Reader.QueryContext(ctx, "SELECT name,credential_id FROM project_app_secret_bindings WHERE project_key=? AND account_id=?", key, account)
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	values := make(map[string]string)
	for rows.Next() {
		var name, id string
		if err := rows.Scan(&name, &id); err != nil {
			return nil, err
		}
		values[name] = id
	}
	return values, rows.Err()
}

func (s *Store) BindProjectAppSecret(ctx context.Context, key, account, name string, credential *string) error {
	if credential == nil {
		_, err := s.DB.ExecContext(ctx, "DELETE FROM project_app_secret_bindings WHERE project_key=? AND account_id=? AND name=?", key, account, name)
		return err
	}
	_, err := s.DB.ExecContext(ctx, "INSERT INTO project_app_secret_bindings(project_key,account_id,name,credential_id) VALUES (?,?,?,?) ON CONFLICT(project_key,account_id,name) DO UPDATE SET credential_id=excluded.credential_id WHERE credential_id<>excluded.credential_id", key, account, name, *credential)
	return err
}

func rekeyProjectApps(ctx context.Context, tx *sql.Tx, old, current string) error {
	for _, query := range []string{
		"INSERT INTO project_app_configs(project_key,spec) SELECT ?2,spec FROM project_app_configs WHERE project_key=?1 ON CONFLICT DO NOTHING",
		"DELETE FROM project_app_configs WHERE project_key=?1 AND project_key<>?2",
		"INSERT INTO project_app_secret_bindings(project_key,account_id,name,credential_id) SELECT ?2,account_id,name,credential_id FROM project_app_secret_bindings WHERE project_key=?1 ON CONFLICT DO NOTHING",
		"DELETE FROM project_app_secret_bindings WHERE project_key=?1 AND project_key<>?2",
		"UPDATE app_instances SET project_key=?2 WHERE project_key=?1 AND node_id=" + LocalNodeSQL,
	} {
		if _, err := tx.ExecContext(ctx, query, old, current); err != nil {
			return err
		}
	}
	return nil
}
