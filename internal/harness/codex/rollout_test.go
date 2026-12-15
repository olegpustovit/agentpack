package codex

import (
	"bytes"
	"database/sql"
	"encoding/json"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/gofrs/flock"
)

const testThread = "01a00000-0000-7000-8000-000000000001"

func rolloutFixture(t *testing.T, data []byte) (native, rollout string) {
	t.Helper()
	user, err := filepath.EvalSymlinks(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	t.Setenv("HOME", user)
	t.Setenv("USERPROFILE", user)
	t.Setenv("AGENTPACK_STAGING_ROOT", t.TempDir())
	native = filepath.Join(user, ".codex")
	rollout = filepath.Join(native, "sessions", "2026", "12", "08", "rollout-2026-12-08T11-22-27-"+testThread+".jsonl")
	if err := os.MkdirAll(filepath.Dir(rollout), 0o700); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(rollout, data, 0o600); err != nil {
		t.Fatal(err)
	}
	return native, rollout
}

func fixtureIndex(t *testing.T, path string) *sql.DB {
	t.Helper()
	if err := os.WriteFile(path, nil, 0o600); err != nil {
		t.Fatal(err)
	}
	db, err := openCodexIndex(path)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = db.Close() })
	return db
}

func TestRepairRolloutRepairsMissingStagedPath(t *testing.T) {
	native, rollout := rolloutFixture(t, []byte("{}\n"))
	db := fixtureIndex(t, filepath.Join(native, "state_5.sqlite"))
	stale := filepath.Join(t.TempDir(), "gone", "sessions", "2026", "12", "08", filepath.Base(rollout))
	if _, err := db.Exec("CREATE TABLE threads(id TEXT PRIMARY KEY, rollout_path TEXT NOT NULL)"); err != nil {
		t.Fatal(err)
	}
	if _, err := db.Exec("INSERT INTO threads VALUES (?, ?), ('other', ?)", testThread, stale, stale); err != nil {
		t.Fatal(err)
	}
	if note, err := repairThreadRollout(t.Context(), t.TempDir(), testThread, nativePlan); note != "" || err != nil {
		t.Fatalf("repair note=%q err=%v", note, err)
	}
	var path, other string
	if err := db.QueryRow("SELECT (SELECT rollout_path FROM threads WHERE id=?), (SELECT rollout_path FROM threads WHERE id='other')", testThread).Scan(&path, &other); err != nil {
		t.Fatal(err)
	}
	if path != rollout || other != stale {
		t.Fatalf("thread=%q other=%q", path, other)
	}
}

func TestRepairOversizedRollout(t *testing.T) {
	template, err := os.ReadFile("testdata/oversized-rollout.jsonl")
	if err != nil {
		t.Fatal(err)
	}
	data := bytes.ReplaceAll(template, []byte("OVERSIZED"), bytes.Repeat([]byte("x"), codexToolInputLimit+1))
	data = bytes.ReplaceAll(data, []byte("AT_LIMIT"), bytes.Repeat([]byte("é"), codexToolInputLimit))
	native, rollout := rolloutFixture(t, data)
	projection := projectionFixture(t, native, len(data))
	home := t.TempDir()
	note, err := repairThreadRollout(t.Context(), home, testThread, nativePlan)
	if err != nil || !strings.Contains(note, "replaced 3 oversized tool inputs") {
		t.Fatalf("repair note=%q err=%v", note, err)
	}
	backups, err := filepath.Glob(rollout + ".bak-oversized-call-*")
	if err != nil || len(backups) != 1 {
		t.Fatalf("backups=%v err=%v", backups, err)
	}
	backup, err := os.ReadFile(backups[0])
	if err != nil || !bytes.Equal(backup, data) {
		t.Fatal("original rollout was not backed up byte for byte")
	}
	got, err := os.ReadFile(rollout)
	if err != nil {
		t.Fatal(err)
	}
	original, repaired := bytes.Split(data, []byte{'\n'}), bytes.Split(got, []byte{'\n'})
	if len(original) != len(repaired) {
		t.Fatal("repair changed the number of records")
	}
	for i := range original {
		if len(original[i]) != len(repaired[i]) {
			t.Fatalf("repair changed line %d's byte offsets", i+1)
		}
		if i != 1 && i != 3 && i != 6 && !bytes.Equal(original[i], repaired[i]) {
			t.Fatalf("repair changed unrelated record %d", i+1)
		}
	}
	var fn, custom struct {
		Payload struct {
			Arguments, Input, Status string
			ID                       string `json:"call_id"`
		}
	}
	if err := json.Unmarshal(repaired[1], &fn); err != nil {
		t.Fatal(err)
	}
	if err := json.Unmarshal(repaired[3], &custom); err != nil {
		t.Fatal(err)
	}
	if fn.Payload.ID != "fn" || fn.Payload.Status != "incomplete" || !json.Valid([]byte(fn.Payload.Arguments)) || !strings.Contains(fn.Payload.Arguments, "was not applied") ||
		custom.Payload.ID != "custom" || !strings.Contains(custom.Payload.Input, "1048577 characters") || !bytes.Contains(repaired[6], []byte("agentpack_recovery")) {
		t.Fatal("stubs lost call metadata, validity, the length, or the execution warning")
	}
	assertProjectionReset(t, projection)
	if note, err := repairThreadRollout(t.Context(), home, testThread, nativePlan); note != "" || err != nil {
		t.Fatalf("second repair note=%q err=%v", note, err)
	}
}

func projectionFixture(t *testing.T, native string, cursor int) *sql.DB {
	t.Helper()
	db := fixtureIndex(t, filepath.Join(native, "thread_history_1.sqlite"))
	for _, table := range []string{"thread_items", "thread_realtime_items", "thread_turns", "thread_history_projection_state"} {
		if _, err := db.Exec("CREATE TABLE " + table + "(thread_id TEXT, next_rollout_byte_offset INTEGER)"); err != nil {
			t.Fatal(err)
		}
		if _, err := db.Exec("INSERT INTO "+table+" VALUES (?, ?), ('other', ?)", testThread, cursor, cursor); err != nil {
			t.Fatal(err)
		}
	}
	return db
}

func assertProjectionReset(t *testing.T, db *sql.DB) {
	t.Helper()
	for _, table := range []string{"thread_items", "thread_realtime_items", "thread_turns", "thread_history_projection_state"} {
		var all, others int
		if err := db.QueryRow("SELECT count(*), count(*) FILTER(WHERE thread_id='other') FROM "+table).Scan(&all, &others); err != nil || all != 1 || others != 1 {
			t.Fatalf("%s: rows=%d, other thread=%d, err=%v", table, all, others, err)
		}
	}
}

func TestRepairRolloutResetsProjectionAfterManualTruncation(t *testing.T) {
	data := []byte("{}\n")
	native, rollout := rolloutFixture(t, data)
	db := projectionFixture(t, native, len(data)+100)
	note, err := repairThreadRollout(t.Context(), t.TempDir(), testThread, nativePlan)
	if err != nil || !strings.Contains(note, "cleared a stale history index") {
		t.Fatalf("repair note=%q err=%v", note, err)
	}
	assertProjectionReset(t, db)
	if got, err := os.ReadFile(rollout); err != nil || !bytes.Equal(got, data) {
		t.Fatal("index repair rewrote the rollout")
	}
}

func TestRepairOversizedRolloutLeavesLiveWriterAlone(t *testing.T) {
	data := append([]byte(`{"type":"response_item","payload":{"type":"custom_tool_call","input":"`), bytes.Repeat([]byte("x"), codexToolInputLimit+1)...)
	data = append(data, `"}}`...)
	native, rollout := rolloutFixture(t, data)
	root := filepath.Join(native, writerLocks)
	if err := os.MkdirAll(root, 0o700); err != nil {
		t.Fatal(err)
	}
	writer := flock.New(filepath.Join(root, testThread+".lock"))
	if err := writer.Lock(); err != nil {
		t.Fatal(err)
	}
	defer writer.Close()
	if note, err := repairThreadRollout(t.Context(), t.TempDir(), testThread, nativePlan); note != "" || err == nil || !strings.Contains(err.Error(), "still has this thread open") {
		t.Fatalf("repair note=%q err=%v", note, err)
	}
	if got, err := os.ReadFile(rollout); err != nil || !bytes.Equal(got, data) {
		t.Fatal("repair rewrote a rollout with a live writer")
	}
}
