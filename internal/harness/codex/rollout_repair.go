package codex

import (
	"bufio"
	"context"
	"database/sql"
	"errors"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"slices"
	"strconv"
	"unicode/utf8"

	"github.com/gofrs/flock"
	"github.com/olegpustovit/agentpack/internal/paths"
	"github.com/tailscale/hujson"
)

const codexToolInputLimit = 1 << 20

func repairRollout(ctx context.Context, path, home, native, indexHome, threadID string, plan planCall) (string, error) {
	source, err := os.Open(path)
	if err != nil {
		return "", err
	}
	defer source.Close()
	info, err := source.Stat()
	if err != nil {
		return "", err
	}
	if !info.Mode().IsRegular() {
		return "", errors.New("Codex rollout is not a regular file")
	}
	if info.Size() <= codexToolInputLimit {
		return repairStaleProjection(ctx, indexHome, threadID, info.Size())
	}
	// Read only this thread's captured prefix. Large replies and tool outputs stay untouched.
	reader := bufio.NewReaderSize(io.NewSectionReader(source, 0, info.Size()), 64<<10)
	var replacement *os.File
	var offset int64
	var replaced int
	for {
		if err := ctx.Err(); err != nil {
			return "", err
		}
		line, readErr := reader.ReadBytes('\n')
		if readErr != nil && readErr != io.EOF {
			return "", readErr
		}
		repaired := repairRolloutLine(line, plan)
		if repaired > 0 && replacement == nil {
			replacement, err = os.CreateTemp(filepath.Dir(path), ".agentpack-rollout-*")
			if err != nil {
				return "", err
			}
			defer os.Remove(replacement.Name())
			defer replacement.Close()
			if _, err := io.Copy(replacement, io.NewSectionReader(source, 0, offset)); err != nil {
				return "", err
			}
		}
		if replacement != nil {
			if _, err := replacement.Write(line); err != nil {
				return "", err
			}
		}
		replaced += repaired
		offset += int64(len(line))
		if readErr == io.EOF {
			break
		}
	}
	if replaced == 0 {
		return repairStaleProjection(ctx, indexHome, threadID, info.Size())
	}
	unlock, err := lockRolloutWriters(home, native, threadID)
	if err != nil {
		return "", err
	}
	defer unlock()
	current, err := os.Stat(path)
	if err != nil {
		return "", err
	}
	if !os.SameFile(info, current) || info.Size() != current.Size() || !info.ModTime().Equal(current.ModTime()) {
		return "", errors.New("Codex rollout changed during repair")
	}
	if err := errors.Join(replacement.Sync(), replacement.Close()); err != nil {
		return "", err
	}
	backup, err := os.CreateTemp(filepath.Dir(path), filepath.Base(path)+".bak-oversized-call-*")
	if err != nil {
		return "", err
	}
	_, copyErr := io.Copy(backup, io.NewSectionReader(source, 0, info.Size()))
	if err := errors.Join(copyErr, backup.Sync(), backup.Close(), source.Close()); err != nil {
		_ = os.Remove(backup.Name())
		return "", err
	}
	// The backup's directory entry must be durable before committing the replacement.
	backupPath := backup.Name() + ".jsonl-backup"
	if err := paths.RenameDurable(backup.Name(), backupPath, false); err != nil {
		return "", err
	}
	if _, err := resetRolloutProjection(ctx, indexHome, threadID, info.Size(), true); err != nil {
		return "", err
	}
	if err := paths.RenameDurable(replacement.Name(), path, true); err != nil {
		return "", err
	}
	return fmt.Sprintf("Agentpack replaced %d oversized tool inputs in Codex history and saved the original rollout as %s. Check the original tool results before retrying any changes.", replaced, filepath.Base(backupPath)), nil
}

func repairStaleProjection(ctx context.Context, indexHome, threadID string, size int64) (string, error) {
	reset, err := resetRolloutProjection(ctx, indexHome, threadID, size, false)
	if reset {
		return "Agentpack cleared a stale history index for this thread. Codex will rebuild it from the rollout.", err
	}
	return "", err
}

func repairRolloutLine(line []byte, plan planCall) int {
	if len(line) <= codexToolInputLimit {
		return 0
	}
	value, err := hujson.Parse(line)
	if err != nil {
		return 0
	}
	switch rolloutString(value.Find("/type")) {
	case "response_item":
		return repairRolloutCall(value.Find("/payload"), line, plan)
	case "compacted":
		// Codex can replay a compaction checkpoint instead of the original response items.
		if history := value.Find("/payload/replacement_history"); history != nil {
			if items, ok := history.Value.(*hujson.Array); ok {
				var repaired int
				for i := range items.Elements {
					repaired += repairRolloutCall(&items.Elements[i], line, plan)
				}
				return repaired
			}
		}
	}
	return 0
}

func repairRolloutCall(call *hujson.Value, line []byte, plan planCall) int {
	if call == nil || call.EndOffset-call.StartOffset <= codexToolInputLimit {
		return 0
	}
	kind := rolloutString(call.Find("/type"))
	field := rolloutRecoveryField(kind, plan)
	if field == "" {
		return 0
	}
	input := call.Find(field)
	if input == nil || input.EndOffset-input.StartOffset <= codexToolInputLimit {
		return 0
	}
	length := utf8.RuneCountInString(rolloutString(input))
	message := rolloutRecoveryMessage(kind, length, plan)
	if message == "" {
		return 0
	}
	if field == "/arguments" {
		message = string(mustJSON(map[string]string{"agentpack_recovery": message}))
	}
	// Paginated forks retain byte offsets into their parent's rollout.
	span := line[input.StartOffset:input.EndOffset]
	replacement := mustJSON(message)
	if len(replacement) > len(span) {
		return 0
	}
	clearFrom := copy(span, replacement)
	for i := clearFrom; i < len(span); i++ {
		span[i] = ' '
	}
	return 1
}

func rolloutRecoveryField(kind string, plan planCall) string {
	if fields := plan(opRolloutRepair, kind); len(fields) == 1 {
		switch fields[0] {
		case "/arguments", "/input":
			return fields[0]
		case "skip":
			return ""
		}
	}
	switch kind {
	case "function_call":
		return "/arguments"
	case "custom_tool_call":
		return "/input"
	default:
		return ""
	}
}

func rolloutRecoveryMessage(kind string, length int, plan planCall) string {
	if result := plan(opRolloutRepair, kind, strconv.Itoa(length)); len(result) == 2 && result[0] == "plan" {
		return result[1]
	} else if len(result) == 1 && result[0] == "skip" {
		return ""
	}
	if length <= codexToolInputLimit {
		return ""
	}
	return fmt.Sprintf("Oversized tool input (%d characters) was removed during recovery and was not applied by recovery. See the original tool output for execution status. Use smaller chunks or files.", length)
}

func rolloutString(value *hujson.Value) string {
	if value != nil {
		if literal, ok := value.Value.(hujson.Literal); ok && literal.Kind() == '"' {
			return literal.String()
		}
	}
	return ""
}

func resetRolloutProjection(ctx context.Context, home, threadID string, size int64, force bool) (bool, error) {
	// Codex 0.170 stores this derived projection separately from its thread and goal metadata.
	index := filepath.Join(home, "thread_history_1.sqlite")
	if _, err := os.Stat(index); os.IsNotExist(err) {
		return false, nil
	} else if err != nil {
		return false, err
	}
	db, err := openCodexIndex(index)
	if err != nil {
		return false, err
	}
	defer db.Close()
	return resetThreadProjection(ctx, db, threadID, size, force)
}

func resetThreadProjection(ctx context.Context, db *sql.DB, threadID string, size int64, force bool) (bool, error) {
	if !force {
		var stale bool
		if err := db.QueryRowContext(ctx, "SELECT EXISTS(SELECT 1 FROM thread_history_projection_state WHERE thread_id=? AND next_rollout_byte_offset>?)", threadID, size).Scan(&stale); err != nil || !stale {
			return false, err
		}
	}
	tx, err := db.BeginTx(ctx, nil)
	if err != nil {
		return false, err
	}
	defer tx.Rollback()
	var cursor int64
	err = tx.QueryRowContext(ctx, "SELECT next_rollout_byte_offset FROM thread_history_projection_state WHERE thread_id=?", threadID).Scan(&cursor)
	if errors.Is(err, sql.ErrNoRows) || err == nil && !force && cursor <= size {
		return false, nil
	}
	if err != nil {
		return false, fmt.Errorf("read Codex history projection: %w", err)
	}
	for _, table := range []string{"thread_items", "thread_realtime_items", "thread_turns", "thread_history_projection_state"} {
		if _, err := tx.ExecContext(ctx, "DELETE FROM "+table+" WHERE thread_id=?", threadID); err != nil {
			return false, fmt.Errorf("reset Codex history projection: %w", err)
		}
	}
	err = tx.Commit()
	return err == nil, err
}

// A live writer can keep appending to the old inode after rename. Codex keeps its writer locks
// per CODEX_HOME, including older Agentpack generations that share this native session directory.
func lockRolloutWriters(home, native, threadID string) (func(), error) {
	locks := []string{filepath.Join(home, writerLocks), filepath.Join(native, writerLocks)}
	generations, err := filepath.Glob(filepath.Join(HomesBase(), "*", "*", "g-*", writerLocks))
	if err != nil {
		return nil, err
	}
	if homeDirectory := filepath.Dir(home); filepath.Base(filepath.Dir(homeDirectory)) == "a" {
		windowsHomes, err := filepath.Glob(filepath.Join(filepath.Dir(homeDirectory), "*", "g-*", writerLocks))
		if err != nil {
			return nil, err
		}
		generations = append(generations, windowsHomes...)
	}
	for _, root := range generations {
		if _, err := os.Stat(filepath.Join(root, threadID+".lock")); err == nil {
			locks = append(locks, root)
		}
	}
	for i, root := range locks {
		if err := os.MkdirAll(root, 0o700); err != nil {
			return nil, err
		}
		resolved, err := filepath.EvalSymlinks(root)
		if err != nil {
			return nil, err
		}
		locks[i] = resolved
	}
	slices.Sort(locks)
	var held []*flock.Flock
	unlock := func() {
		for i := len(held) - 1; i >= 0; i-- {
			_ = held[i].Close()
		}
	}
	for _, root := range slices.Compact(locks) {
		coordination := flock.New(filepath.Join(root, ".coordination.lock"), flock.SetFlag(os.O_RDWR|os.O_CREATE))
		held = append(held, coordination)
		locked, err := coordination.TryRLock()
		if err != nil || !locked {
			unlock()
			return nil, fmt.Errorf("coordinate Codex rollout repair: %w", errors.Join(err, errors.New("Codex is using its history store")))
		}
		writer := flock.New(filepath.Join(root, threadID+".lock"), flock.SetFlag(os.O_RDWR|os.O_CREATE))
		held = append(held, writer)
		locked, err = writer.TryLock()
		if err != nil || !locked {
			unlock()
			return nil, fmt.Errorf("lock Codex rollout for repair: %w", errors.Join(err, errors.New("Codex still has this thread open")))
		}
	}
	return unlock, nil
}
