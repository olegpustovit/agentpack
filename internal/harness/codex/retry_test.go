package codex

import (
	"database/sql"
	"encoding/json"
	"net/url"
	"os"
	"path/filepath"
	"testing"
	"time"
)

// What codex-acp 2.8.0 over Codex 0.170 sent for a 503 "at capacity" answer with Retry-After (the
// 2026-12-02 incident's error): the capacity text arrives as responseStreamDisconnected.
const capacityRetryLine = `{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"01a236f1-thread","update":{"_meta":{"codex":{"error":{"additionalDetails":"Selected model is at capacity. Please try a different model.","codexErrorInfo":{"responseStreamDisconnected":{"httpStatusCode":null}},"message":"Reconnecting... 1/5","misalignment":null,"turnId":"t1","willRetry":true}}},"sessionUpdate":"session_info_update"}}}`

func TestAdaptAgentLineReportsCodexRetryWithLoggedWait(t *testing.T) {
	user := t.TempDir()
	t.Setenv("HOME", user)
	t.Setenv("USERPROFILE", user)
	native := filepath.Join(user, ".codex")
	if err := os.MkdirAll(native, 0o755); err != nil {
		t.Fatal(err)
	}
	db, err := sql.Open("sqlite3", "file:"+url.PathEscape(filepath.ToSlash(filepath.Join(native, "logs_2.sqlite"))))
	if err != nil {
		t.Fatal(err)
	}
	defer db.Close()
	logged := time.Now().Truncate(time.Second)
	if _, err := db.Exec(`CREATE TABLE logs (id INTEGER PRIMARY KEY AUTOINCREMENT, ts INTEGER NOT NULL, ts_nanos INTEGER NOT NULL, level TEXT NOT NULL, target TEXT NOT NULL, feedback_log_body TEXT, thread_id TEXT)`); err != nil {
		t.Fatal(err)
	}
	body := `session_loop{thread_id=01a236f1-thread}:turn{turn.id="t1"}: stream disconnected - retrying sampling request (1/5 in 338.995500931s)... retries=1 max_retries=5 sampling_error=Selected model is at capacity. Please try a different model.`
	for _, row := range []struct{ thread, body string }{
		{"other-thread", body},
		{"01a236f1-thread", `stream disconnected - retrying sampling request (2/5 in 1s)...`},
		{"01a236f1-thread", body},
	} {
		if _, err := db.Exec(`INSERT INTO logs (ts, ts_nanos, level, target, feedback_log_body, thread_id) VALUES (?, 500000000, 'WARN', 'codex_core::responses_retry', ?, ?)`, logged.Unix(), row.body, row.thread); err != nil {
			t.Fatal(err)
		}
	}

	result := adaptAgentLine(t.TempDir(), nativePlan)([]byte(capacityRetryLine))
	if result.Forward != nil || len(result.Log) != 1 || result.Log[0].Kind != "retry_status" || result.Later == nil {
		t.Fatalf("result = %+v", result)
	}
	var now struct {
		Title, Details       string
		Attempt, MaxAttempts int
		RetryAt              *int64
	}
	if err := json.Unmarshal(result.Log[0].Payload, &now); err != nil {
		t.Fatal(err)
	}
	if now.Title != "Model at capacity" || now.Details != "Selected model is at capacity. Please try a different model." || now.Attempt != 1 || now.MaxAttempts != 5 || now.RetryAt != nil {
		t.Fatalf("first row = %s", result.Log[0].Payload)
	}
	later := result.Later()
	if len(later) != 1 || json.Unmarshal(later[0].Payload, &now) != nil || now.RetryAt == nil {
		t.Fatalf("later rows = %+v", later)
	}
	want := logged.Add(500*time.Millisecond + 338995500931*time.Nanosecond).UnixMilli()
	if *now.RetryAt != want {
		t.Fatalf("retryAt = %d, want %d (the logged line's time plus its wait)", *now.RetryAt, want)
	}
}

// Without its log line the wait stays unknown rather than guessed.
func TestAdaptAgentLineLeavesUnloggedWaitUnknown(t *testing.T) {
	user := t.TempDir()
	t.Setenv("HOME", user)
	t.Setenv("USERPROFILE", user)
	result := adaptAgentLine(t.TempDir(), nativePlan)([]byte(capacityRetryLine))
	if result.Later == nil || result.Later() != nil {
		t.Fatal("a missing log database must add no wait")
	}
}

func TestAdaptAgentLineIgnoresOtherLines(t *testing.T) {
	for _, line := range []string{
		`{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"\"willRetry\":true"}}}}`,
		`{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"session_info_update","_meta":{"codex":{"error":{"message":"boom","willRetry":false}}}}}}`,
	} {
		if result := adaptAgentLine("", nativePlan)([]byte(line)); result.Log != nil || result.Later != nil || result.Forward != nil {
			t.Fatalf("%s adapted to %+v", line, result)
		}
	}
}

func TestRetryTitle(t *testing.T) {
	if got, _, _, _ := retryPolicy(json.RawMessage(`{"responseStreamDisconnected":{"httpStatusCode":null}}`), "Selected model is at capacity. Please try a different model.", "", nativePlan); got != "Model at capacity" {
		t.Errorf("capacity text titled %q", got)
	}
	for info, want := range map[string]string{
		`"serverOverloaded"`: "Model at capacity",
		`{"responseStreamDisconnected":{"httpStatusCode":429}}`:     "Rate limited",
		`{"responseStreamConnectionFailed":{"httpStatusCode":503}}`: "Model service error",
		`{"responseStreamDisconnected":{"httpStatusCode":null}}`:    "Connection lost",
		`null`: "Model request failed",
	} {
		if got, _, _, _ := retryPolicy(json.RawMessage(info), "stream disconnected before completion", "", nativePlan); got != want {
			t.Errorf("retryTitle(%s) = %q, want %q", info, got, want)
		}
	}
}
