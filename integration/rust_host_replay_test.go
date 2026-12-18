package integration

import (
	"database/sql"
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

// Record only explicit observations from synthetic Go scenarios. Never dump a live home or HTTP traffic.
func recordGoParity(t *testing.T, name string, value any) {
	t.Helper()
	if dir := goParityFixtureDir(t); dir != "" {
		data, err := json.MarshalIndent(value, "", "  ")
		if err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(filepath.Join(dir, name), append(data, '\n'), 0o600); err != nil {
			t.Fatal(err)
		}
	}
}

func goParityFixtureDir(t *testing.T) string {
	t.Helper()
	root := os.Getenv("AGENTPACK_RECORD_PARITY")
	if root == "" {
		return ""
	}
	if !filepath.IsAbs(root) {
		t.Fatal("AGENTPACK_RECORD_PARITY must be an absolute path")
	}
	dir := filepath.Join(root, filepath.FromSlash(t.Name()))
	if err := os.MkdirAll(dir, 0o700); err != nil {
		t.Fatal(err)
	}
	return dir
}

type goParityCommand struct {
	Args           []string `json:"args"`
	ExitCode       int      `json:"exit_code"`
	Stdout         string   `json:"stdout"`
	StderrContains []string `json:"stderr_contains,omitempty"`
	State          string   `json:"state,omitempty"`
	Stdin          string   `json:"stdin,omitempty"`
	FoldWhitespace bool     `json:"fold_whitespace,omitempty"`
}

type goParityHTTP struct {
	Method       string            `json:"method"`
	Path         string            `json:"path"`
	Request      map[string]string `json:"request,omitempty"`
	Input        string            `json:"input,omitempty"`
	InputB64     string            `json:"input_b64,omitempty"`
	Status       int               `json:"status"`
	Headers      []string          `json:"headers"`
	Body         []string          `json:"body"`
	BodyB64      string            `json:"body_b64,omitempty"`
	BeforeSQL    string            `json:"before_sql,omitempty"`
	Denied       bool              `json:"denied,omitempty"`
	RaceStatuses []int             `json:"race_statuses,omitempty"`
}

// goParitySeedRows exports only named rows from a test's synthetic SQLite store.
// SQLite quotes JSON strings and blobs without changing the bytes under test.
func goParitySeedRows(t *testing.T, db *sql.DB, table, fields string) []string {
	t.Helper()
	columns := strings.Split(fields, ",")
	for i, column := range columns {
		columns[i] = "quote(" + column + ")"
	}
	query := fmt.Sprintf("SELECT %s FROM %s ORDER BY %s", strings.Join(columns, " || ',' || "), table, fields)
	rows, err := db.Query(query)
	if err != nil {
		t.Fatal(err)
	}
	defer rows.Close()
	var seed []string
	for rows.Next() {
		var values string
		if err := rows.Scan(&values); err != nil {
			t.Fatal(err)
		}
		seed = append(seed, fmt.Sprintf("INSERT INTO %s(%s) VALUES (%s)", table, fields, values))
	}
	if err := rows.Err(); err != nil {
		t.Fatal(err)
	}
	return seed
}
