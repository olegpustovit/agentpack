package state

import (
	"context"
	"database/sql"
	"encoding/json"
	"errors"
	"reflect"
	"slices"
	"time"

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

// rekeyProjectApps moves a project's apps to its new key. Both keys can hold definitions (one machine
// defined apps under the origin while another still used its local key), so it merges them: on a name
// clash the more recently written document wins, and the clashing names are returned for the caller to log.
func rekeyProjectApps(ctx context.Context, tx *sql.Tx, old, current string) ([]string, error) {
	if old == current {
		return nil, nil
	}
	clashes, err := mergeProjectAppConfigs(ctx, tx, old, current)
	if err != nil {
		return nil, err
	}
	for _, query := range []string{
		"INSERT INTO project_app_secret_bindings(project_key,account_id,name,credential_id) SELECT ?2,account_id,name,credential_id FROM project_app_secret_bindings WHERE project_key=?1 ON CONFLICT DO NOTHING",
		"DELETE FROM project_app_secret_bindings WHERE project_key=?1 AND project_key<>?2",
		"UPDATE app_instances SET project_key=?2 WHERE project_key=?1 AND node_id=" + LocalNodeSQL,
	} {
		if _, err := tx.ExecContext(ctx, query, old, current); err != nil {
			return nil, err
		}
	}
	return clashes, nil
}

func mergeProjectAppConfigs(ctx context.Context, tx *sql.Tx, old, current string) ([]string, error) {
	const query = "SELECT spec FROM project_app_configs WHERE project_key=?"
	var exists bool
	if err := tx.QueryRowContext(ctx, "SELECT EXISTS("+query+")", old).Scan(&exists); err != nil || !exists {
		return nil, err
	}
	from, err := readAppConfig(tx.QueryRowContext(ctx, query, old))
	if err != nil {
		return nil, err
	}
	into, err := readAppConfig(tx.QueryRowContext(ctx, query, current))
	if err != nil {
		return nil, err
	}
	var fromClock, intoClock int64
	for key, clock := range map[string]*int64{old: &fromClock, current: &intoClock} {
		if err := tx.QueryRowContext(ctx, `SELECT coalesce(max(hlc),0) FROM field_clock WHERE "table"='project_app_configs' AND pk=CAST(json_array(?) AS BLOB)`, key).Scan(clock); err != nil {
			return nil, err
		}
	}
	newer := fromClock > intoClock
	var clashes []string
	for name, app := range from.Apps {
		if existing, ok := into.Apps[name]; ok && !reflect.DeepEqual(existing, app) {
			clashes = append(clashes, "app "+name)
			if !newer {
				continue
			}
		}
		into.Apps[name] = app
	}
	for name, entry := range from.Env {
		if existing, ok := into.Env[name]; ok && !reflect.DeepEqual(existing, entry) {
			clashes = append(clashes, "env "+name)
			if !newer {
				continue
			}
		}
		into.Env[name] = entry
	}
	if into.Validate() != nil {
		// The halves conflict (an app override shadows a secret): keep the newer document whole.
		clashes = append(clashes, "configuration")
		into = from
		if !newer {
			if into, err = readAppConfig(tx.QueryRowContext(ctx, query, current)); err != nil {
				return nil, err
			}
		}
	}
	slices.Sort(clashes)
	if err := putProjectAppConfig(ctx, tx, current, into); err != nil {
		return nil, err
	}
	_, err = tx.ExecContext(ctx, "DELETE FROM project_app_configs WHERE project_key=?", old)
	return clashes, err
}

// AppInstance is the latest run of a checkout's app on one node.
type AppInstance struct {
	NodeID     string `json:"node_id"`
	Directory  string `json:"directory"`
	Name       string `json:"name"`
	ProjectKey string `json:"project_key"`
	RunID      string `json:"run_id,omitempty"`
	AccountID  string `json:"-"`
	State      string `json:"state"`
	Port       int    `json:"port,omitempty"`
	URLPath    string `json:"url_path,omitempty"`
	StartedAt  int64  `json:"started_at,omitempty"`
	UpdatedAt  int64  `json:"updated_at,omitempty"`
	EndedAt    int64  `json:"ended_at,omitempty"`
	ExitCode   *int   `json:"exit_code,omitempty"`
	ErrorCode  string `json:"error_code,omitempty"`
	TraceID    string `json:"trace_id,omitempty"`
}

func (a AppInstance) Active() bool {
	return a.State == "preparing" || a.State == "starting" || a.State == "running" || a.State == "stopping"
}

const appFields = "node_id,directory,name,project_key,run_id,account_id,state,port,url_path,started_at,updated_at,ended_at,exit_code,error_code,trace_id"

func scanAppInstance(row interface{ Scan(...any) error }) (AppInstance, error) {
	var a AppInstance
	err := row.Scan(&a.NodeID, &a.Directory, &a.Name, &a.ProjectKey, &a.RunID, &a.AccountID, &a.State, &a.Port, &a.URLPath, &a.StartedAt, &a.UpdatedAt, &a.EndedAt, &a.ExitCode, &a.ErrorCode, &a.TraceID)
	return a, err
}

func (s *Store) AppInstance(ctx context.Context, node, directory, name string) (AppInstance, error) {
	return scanAppInstance(s.Reader.QueryRowContext(ctx, "SELECT "+appFields+" FROM app_instances WHERE node_id=? AND directory=? AND name=?", node, directory, name))
}

func (s *Store) LocalAppRun(ctx context.Context, run string) (AppInstance, error) {
	return scanAppInstance(s.Reader.QueryRowContext(ctx, "SELECT "+appFields+" FROM app_instances WHERE node_id="+LocalNodeSQL+" AND run_id=?", run))
}

func (s *Store) AppInstances(ctx context.Context, project, node, account string) ([]AppInstance, error) {
	rows, err := s.Reader.QueryContext(ctx, "SELECT "+appFields+" FROM app_instances WHERE project_key=? AND node_id=? AND account_id=? ORDER BY directory,name", project, node, account)
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	var instances []AppInstance
	for rows.Next() {
		a, err := scanAppInstance(rows)
		if err != nil {
			return nil, err
		}
		instances = append(instances, a)
	}
	return instances, rows.Err()
}

func (s *Store) ClaimApp(ctx context.Context, a AppInstance, requestID string, restart bool) (bool, error) {
	tx, err := s.DB.BeginTx(ctx, nil)
	if err != nil {
		return false, err
	}
	defer tx.Rollback()
	result, err := tx.ExecContext(ctx, `INSERT INTO app_instances(`+appFields+`) VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)
 ON CONFLICT(node_id,directory,name) DO UPDATE SET project_key=excluded.project_key,run_id=excluded.run_id,account_id=excluded.account_id,state=excluded.state,port=excluded.port,url_path=excluded.url_path,started_at=excluded.started_at,updated_at=excluded.updated_at,ended_at=0,exit_code=NULL,error_code='',trace_id=excluded.trace_id
 WHERE state IN ('stopped','failed')`, a.NodeID, a.Directory, a.Name, a.ProjectKey, a.RunID, a.AccountID, a.State, a.Port, a.URLPath, a.StartedAt, a.UpdatedAt, a.EndedAt, a.ExitCode, a.ErrorCode, a.TraceID)
	if err != nil {
		return false, err
	}
	n, err := result.RowsAffected()
	if err != nil || n != 1 {
		return false, err
	}
	if _, err = tx.ExecContext(ctx, "INSERT INTO app_start_requests (directory,name,run_id,request_id,restart) VALUES (?,?,?,?,?) ON CONFLICT(directory,name) DO UPDATE SET run_id=excluded.run_id,request_id=excluded.request_id,restart=excluded.restart", a.Directory, a.Name, a.RunID, requestID, restart); err != nil {
		return false, err
	}
	return true, tx.Commit()
}

func (s *Store) ClaimAppPort(ctx context.Context, run string, port int) (bool, error) {
	result, err := s.DB.ExecContext(ctx, `UPDATE app_instances SET port=?2 WHERE node_id=`+LocalNodeSQL+` AND run_id=?1 AND state IN ('preparing','starting') AND NOT EXISTS (SELECT 1 FROM app_instances WHERE node_id=`+LocalNodeSQL+` AND state IN ('preparing','starting','running','stopping') AND port<>0 AND port BETWEEN ?2-9 AND ?2+9)`, run, port)
	if err != nil {
		return false, err
	}
	n, err := result.RowsAffected()
	return n == 1, err
}

func (s *Store) SetAppPhase(ctx context.Context, run, phase, code string, exit *int) error {
	now := time.Now().UnixMilli()
	_, err := s.DB.ExecContext(ctx, `UPDATE app_instances SET state=?2,error_code=?3,exit_code=?4,updated_at=?5,ended_at=CASE WHEN ?2 IN ('stopped','failed') THEN ?5 ELSE 0 END WHERE node_id=`+LocalNodeSQL+` AND run_id=?1 AND state IN ('preparing','starting','running','stopping') AND (state<>'stopping' OR ?2 NOT IN ('preparing','starting','running'))`, run, phase, code, exit, now)
	return err
}

func (s *Store) ActiveLocalApps(ctx context.Context) ([]AppInstance, error) {
	rows, err := s.Reader.QueryContext(ctx, "SELECT "+appFields+" FROM app_instances WHERE node_id="+LocalNodeSQL+" AND state IN ('preparing','starting','running','stopping')")
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	var out []AppInstance
	for rows.Next() {
		row, err := scanAppInstance(rows)
		if err != nil {
			return nil, err
		}
		out = append(out, row)
	}
	return out, rows.Err()
}

func (s *Store) AppStartRequest(ctx context.Context, a AppInstance) (string, bool, error) {
	var request string
	var restart bool
	err := s.Reader.QueryRowContext(ctx, "SELECT request_id,restart FROM app_start_requests WHERE directory=? AND name=? AND run_id=?", a.Directory, a.Name, a.RunID).Scan(&request, &restart)
	if errors.Is(err, sql.ErrNoRows) {
		err = nil
	}
	return request, restart, err
}

func (s *Store) HasProjectApps(ctx context.Context, key string) (bool, error) {
	var found bool
	err := s.Reader.QueryRowContext(ctx, "SELECT EXISTS (SELECT 1 FROM project_app_configs WHERE project_key=?1 UNION ALL SELECT 1 FROM project_app_secret_bindings WHERE project_key=?1 UNION ALL SELECT 1 FROM app_instances WHERE project_key=?1 AND node_id="+LocalNodeSQL+")", key).Scan(&found)
	return found, err
}
