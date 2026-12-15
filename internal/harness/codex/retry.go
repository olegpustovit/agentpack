package codex

import (
	"bytes"
	"cmp"
	"context"
	"database/sql"
	"encoding/json"
	"net/url"
	"path/filepath"
	"regexp"
	"strconv"
	"strings"
	"time"

	base "github.com/olegpustovit/agentpack/internal/harness"
	"github.com/olegpustovit/agentpack/internal/obs"
)

// Codex retries a failed model request itself. Its client event names only the attempt
// ("Reconnecting... 1/5") and the error; the wait it chose is only in its log database.
var (
	retryAttempt = regexp.MustCompile(`(\d+)/(\d+)`)
	retryLogLine = regexp.MustCompile(`retrying sampling request \((\d+)/(\d+) in ([^)]+)\)`)
)

// retryLogWait covers Codex's batched log writes (seen ~8 s late); a row that never shows leaves the wait unknown.
var retryLogPoll, retryLogWait = 500 * time.Millisecond, 30 * time.Second

// adaptAgentLine turns codex-acp's retry notice (session_info_update with _meta.codex.error and
// willRetry) into a retry_status row, then adds the wait Codex logged for that attempt.
func adaptAgentLine(home string, plan planCall) func([]byte) base.AgentAdaptResult {
	return func(line []byte) base.AgentAdaptResult {
		if !bytes.Contains(line, []byte(`"willRetry":true`)) {
			return base.AgentAdaptResult{}
		}
		var message struct {
			Method string `json:"method"`
			Params struct {
				SessionID string `json:"sessionId"`
				Update    struct {
					Kind string `json:"sessionUpdate"`
					Meta struct {
						Codex struct {
							Error *struct {
								Message           string          `json:"message"`
								CodexErrorInfo    json.RawMessage `json:"codexErrorInfo"`
								AdditionalDetails string          `json:"additionalDetails"`
								WillRetry         bool            `json:"willRetry"`
							} `json:"error"`
						} `json:"codex"`
					} `json:"_meta"`
				} `json:"update"`
			} `json:"params"`
		}
		if json.Unmarshal(line, &message) != nil || message.Method != "session/update" || message.Params.Update.Kind != "session_info_update" {
			return base.AgentAdaptResult{}
		}
		failure := message.Params.Update.Meta.Codex.Error
		if failure == nil || !failure.WillRetry {
			return base.AgentAdaptResult{}
		}
		details := cmp.Or(failure.AdditionalDetails, failure.Message)
		title, attempt, limit, hasAttempt := retryPolicy(failure.CodexErrorInfo, details, failure.Message, plan)
		status := map[string]any{"sessionUpdate": "retry_status", "title": title, "details": details}
		if !hasAttempt {
			return base.AgentAdaptResult{Log: []base.LogKind{{Kind: "retry_status", Payload: mustJSON(status)}}}
		}
		status["attempt"], status["maxAttempts"] = attempt, limit
		thread, seen := message.Params.SessionID, time.Now()
		return base.AgentAdaptResult{
			Log: []base.LogKind{{Kind: "retry_status", Payload: mustJSON(status)}},
			Later: func() []base.LogKind {
				at, ok := loggedRetryAt(home, thread, attempt, limit, seen)
				if !ok {
					return nil
				}
				status["retryAt"] = at.UnixMilli()
				return []base.LogKind{{Kind: "retry_status", Payload: mustJSON(status)}}
			},
		}
	}
}

// retryPolicy reads Codex's codexErrorInfo (a string or a one-key object). Codex
// reports a capacity retry as responseStreamDisconnected, so its fixed capacity text decides first.
func retryPolicy(info json.RawMessage, details, message string, plan planCall) (title string, attempt, limit int, hasAttempt bool) {
	capacity := strings.Contains(details, "Selected model is at capacity")
	var name string
	if json.Unmarshal(info, &name) != nil {
		var object map[string]struct {
			HTTPStatusCode *int `json:"httpStatusCode"`
		}
		_ = json.Unmarshal(info, &object)
		for key, value := range object {
			name = key
			if value.HTTPStatusCode != nil && *value.HTTPStatusCode == 429 {
				name = "rateLimitExceeded"
			} else if value.HTTPStatusCode != nil && *value.HTTPStatusCode >= 500 {
				name = "internalServerError"
			}
		}
	}
	condition := ""
	if capacity {
		condition = "capacity"
	}
	if result := plan(opRetry, name, condition, message); len(result) == 1 {
		return result[0], 0, 0, false
	} else if len(result) == 4 && result[0] == "plan" {
		attempt, _ := strconv.Atoi(result[2])
		limit, _ := strconv.Atoi(result[3])
		return result[1], attempt, limit, true
	}
	if result := plan(3, name, condition); len(result) == 1 {
		title = result[0]
	} else {
		title = retryTitle(name, capacity)
	}
	if match := retryAttempt.FindStringSubmatch(message); match != nil {
		attempt, _ := strconv.Atoi(match[1])
		limit, _ := strconv.Atoi(match[2])
		return title, attempt, limit, true
	}
	return title, 0, 0, false
}

func retryTitle(name string, capacity bool) string {
	if capacity {
		return "Model at capacity"
	}
	switch name {
	case "serverOverloaded":
		return "Model at capacity"
	case "rateLimitExceeded":
		return "Rate limited"
	case "internalServerError":
		return "Model service error"
	case "httpConnectionFailed", "responseStreamConnectionFailed", "responseStreamDisconnected":
		return "Connection lost"
	default:
		return "Model request failed"
	}
}

// loggedRetryAt polls Codex's log database for this attempt's "retrying sampling request (n/m in d)"
// line and returns when that wait ends, timed from the line's own timestamp.
func loggedRetryAt(home, thread string, attempt, limit int, seen time.Time) (time.Time, bool) {
	native, ok := nativeHome()
	if !ok || thread == "" {
		return time.Time{}, false
	}
	databases, _ := filepath.Glob(filepath.Join(sqliteHome(home, native), "logs_*.sqlite"))
	for deadline := time.Now().Add(retryLogWait); ; time.Sleep(retryLogPoll) {
		for _, path := range databases {
			at, ok, err := retryAtIn(path, thread, attempt, limit, seen)
			if err != nil {
				_, event := obs.Start(context.Background(), "worker", "codex_retry_log")
				event.Fail(err)
				event.End()
				return time.Time{}, false
			}
			if ok {
				return at, true
			}
		}
		if len(databases) == 0 || time.Now().After(deadline) {
			return time.Time{}, false
		}
	}
}

func retryAtIn(path, thread string, attempt, limit int, seen time.Time) (time.Time, bool, error) {
	db, err := sql.Open("sqlite3", "file:"+url.PathEscape(filepath.ToSlash(path))+"?mode=ro&_pragma=busy_timeout(1000)")
	if err != nil {
		return time.Time{}, false, err
	}
	defer db.Close()
	// The line comes just before the client event; a minute of slack absorbs clock and batching.
	rows, err := db.Query(`SELECT ts, ts_nanos, feedback_log_body FROM logs
		WHERE thread_id=? AND target='codex_core::responses_retry' AND ts>=?
		ORDER BY ts DESC, ts_nanos DESC, id DESC LIMIT 5`, thread, seen.Add(-time.Minute).Unix())
	if err != nil {
		return time.Time{}, false, err
	}
	defer rows.Close()
	for rows.Next() {
		var seconds, nanos int64
		var body string
		if rows.Scan(&seconds, &nanos, &body) != nil {
			continue
		}
		match := retryLogLine.FindStringSubmatch(body)
		if match == nil || match[1] != strconv.Itoa(attempt) || match[2] != strconv.Itoa(limit) {
			continue
		}
		// Rust prints the wait as Debug Duration: "338.995500931s", "193ms", "1.5µs".
		wait, err := time.ParseDuration(match[3])
		if err != nil {
			continue
		}
		return time.Unix(seconds, nanos).Add(wait), true, nil
	}
	return time.Time{}, false, rows.Err()
}

func mustJSON(value any) json.RawMessage {
	data, _ := json.Marshal(value)
	return data
}
