package codex

import (
	"context"
	"database/sql"
	"errors"
	"fmt"
	"net/url"
	"os"
	"path/filepath"
	"regexp"
	"strings"

	_ "github.com/ncruces/go-sqlite3/driver"
	"github.com/olegpustovit/agentpack/internal/obs"
)

var codexThreadID = regexp.MustCompile("^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$")

// sqliteHome is where the staged Codex keeps its thread index: the staged config's sqlite_home.
func sqliteHome(home, native string) string {
	root := make(map[string]any)
	if data, err := os.ReadFile(filepath.Join(home, "config.toml")); err == nil && jsonOrToml(data, &root) == nil {
		if value, ok := root["sqlite_home"].(string); ok && value != "" {
			return value
		}
	}
	return native
}

func repairThreadRollout(ctx context.Context, home, threadID string, plan planCall) (string, error) {
	native, ok := nativeHome()
	if !ok || !codexThreadID.MatchString(threadID) {
		return "", nil
	}
	indexHome := sqliteHome(home, native)
	file, err := findThreadRollout(ctx, indexHome, native, threadID)
	if err != nil {
		// An unreadable or outdated index should not prevent Codex from locating an otherwise healthy thread.
		_, event := obs.Start(ctx, "worker", "codex_rollout_index")
		event.Fail(err)
		event.End()
	}
	if file == "" {
		return "", nil
	}
	return repairRollout(ctx, file, home, native, indexHome, threadID, plan)
}

func findThreadRollout(ctx context.Context, indexHome, native, threadID string) (string, error) {
	indexes, err := filepath.Glob(filepath.Join(indexHome, "state_*.sqlite"))
	if err != nil {
		return "", err
	}
	// Use the latest index first. An older installation can leave its index behind.
	var indexErr error
	for i := len(indexes) - 1; i >= 0; i-- {
		file, err := indexedRollout(ctx, indexes[i], native, threadID)
		if file != "" {
			return file, err
		}
		indexErr = errors.Join(indexErr, err)
	}
	// Codex can load a thread by its filename before it has indexed it locally.
	for _, dir := range []string{filepath.Join(native, "sessions", "*", "*", "*"), filepath.Join(native, "archived_sessions")} {
		files, err := filepath.Glob(filepath.Join(dir, "rollout-*-"+threadID+".jsonl"))
		if err != nil {
			return "", err
		}
		for _, file := range files {
			if resolved := nativeRollout(native, file); resolved != "" {
				return resolved, indexErr
			}
		}
	}
	return "", indexErr
}

func openCodexIndex(path string) (*sql.DB, error) {
	return sql.Open("sqlite3", "file:"+url.PathEscape(filepath.ToSlash(path))+"?mode=rw&_pragma=busy_timeout(5000)")
}

// Codex records the path through the staged CODEX_HOME, whose generation can later be removed.
func indexedRollout(ctx context.Context, index, native, threadID string) (string, error) {
	db, err := openCodexIndex(index)
	if err != nil {
		return "", err
	}
	defer db.Close()
	var recorded string
	err = db.QueryRowContext(ctx, "SELECT rollout_path FROM threads WHERE id=?", threadID).Scan(&recorded)
	if errors.Is(err, sql.ErrNoRows) || err == nil && recorded == "" {
		return "", nil
	}
	if err != nil {
		return "", fmt.Errorf("read Codex rollout index: %w", err)
	}
	if file := nativeRollout(native, recorded); file != "" {
		return file, nil
	}
	for _, name := range durableDirectories {
		marker := string(filepath.Separator) + name + string(filepath.Separator)
		_, suffix, found := strings.Cut(recorded, marker)
		if !found || !filepath.IsLocal(suffix) {
			continue
		}
		file := nativeRollout(native, filepath.Join(native, name, suffix))
		if file != "" {
			_, err := db.ExecContext(ctx, "UPDATE threads SET rollout_path=? WHERE id=? AND rollout_path=?", file, threadID, recorded)
			return file, err
		}
	}
	return "", nil
}

func nativeRollout(native, path string) string {
	if filepath.Ext(path) != ".jsonl" || !strings.HasPrefix(filepath.Base(path), "rollout-") {
		return ""
	}
	file, err := filepath.EvalSymlinks(path)
	if err != nil {
		return ""
	}
	info, err := os.Stat(file)
	if err != nil || !info.Mode().IsRegular() {
		return ""
	}
	for _, name := range durableDirectories {
		root, err := filepath.EvalSymlinks(filepath.Join(native, name))
		if err == nil {
			if relative, err := filepath.Rel(root, file); err == nil && filepath.IsLocal(relative) && relative != "." {
				return file
			}
		}
	}
	return ""
}
