package integration

import (
	"bytes"
	"crypto/sha256"
	"database/sql"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/url"
	"os"
	"os/exec"
	"path/filepath"
	"reflect"
	"runtime"
	"strings"
	"testing"

	"github.com/olegpustovit/agentpack/internal/cli"
	"github.com/olegpustovit/agentpack/internal/state"
)

type stateInspection struct {
	Schema    int64                `json:"schema_version"`
	Site      string               `json:"site_id"`
	Ingestion int64                `json:"ingestion_version"`
	Positions []inspectionPosition `json:"origin_positions"`
}

type inspectionPosition struct {
	Origin string `json:"origin"`
	Seq    int64  `json:"seq"`
}

func TestRustStateInspectionGoParity(t *testing.T) {
	host := rustHost(t)
	library := os.Getenv("AGENTPACK_RUST_DB")
	if library == "" {
		t.Skip("set AGENTPACK_RUST_DB to the real DB dylib")
	}
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	root := t.TempDir()
	binary := filepath.Join(root, "bin", filepath.Base(host))
	if err := os.MkdirAll(filepath.Dir(binary), 0700); err != nil {
		t.Fatal(err)
	}
	copyParityFile(t, host, binary, 0700)
	home := filepath.Join(t.TempDir(), "state é")
	t.Setenv("AGENTPACK_HOME", home)
	path := filepath.Join(home, "state.db")
	run := func(args ...string) (string, error) {
		output, err := exec.CommandContext(t.Context(), binary, append([]string{"state", "inspect"}, args...)...).CombinedOutput()
		return strings.TrimSpace(string(output)), err
	}
	requireFailure := func(fragment string, args ...string) {
		t.Helper()
		if got, err := run(args...); err == nil || !strings.Contains(got, fragment) {
			t.Fatalf("inspect got %q %v, want failure containing %q", got, err, fragment)
		}
	}
	requireFailure("state.db")
	if _, err := os.Stat(home); !errors.Is(err, os.ErrNotExist) {
		t.Fatalf("inspect created state directory: %v", err)
	}
	store, err := state.Open(home)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = store.Close() })
	if _, err := store.DB.Exec("INSERT INTO sessions(id,name) VALUES ('fixture-session','example')"); err != nil {
		t.Fatal(err)
	}
	if _, err := store.DB.Exec("INSERT INTO peer_positions(origin,seq) VALUES (?,7)", bytes.Repeat([]byte{0xab}, 16)); err != nil {
		t.Fatal(err)
	}
	requireFailure("no verified db pin")
	libPath := filepath.Join(root, "agentpack-libs", "db", "1.2.3", rustParityLibraryName("db"))
	if err := os.MkdirAll(filepath.Dir(libPath), 0700); err != nil {
		t.Fatal(err)
	}
	contents := copyParityFile(t, library, libPath, 0700)
	digest := sha256.Sum256(contents)
	manifest := filepath.Join(root, "release-manifest.json")
	writePin := func(digest [32]byte) {
		t.Helper()
		pin := fmt.Sprintf(`{"abi_major":1,"libraries":[{"name":"db","version":"1.2.3","sha256":{"%s/%s":"%x"}}]}`, runtime.GOOS, runtime.GOARCH, digest)
		if err := os.WriteFile(manifest, []byte(pin), 0600); err != nil {
			t.Fatal(err)
		}
	}
	writePin([32]byte{})
	requireFailure("SHA-256")
	writePin(digest)
	var want stateInspection
	if err := store.Reader.QueryRow("SELECT version FROM schema_meta").Scan(&want.Schema); err != nil {
		t.Fatal(err)
	}
	site, err := store.SiteID(t.Context())
	if err != nil {
		t.Fatal(err)
	}
	want.Site = fmt.Sprintf("%x", site)
	want.Ingestion, err = store.DBVersion(t.Context())
	if err != nil {
		t.Fatal(err)
	}
	positions, err := store.Replicator().Positions(t.Context())
	if err != nil {
		t.Fatal(err)
	}
	if len(positions) < 2 || want.Ingestion == 0 {
		t.Fatalf("fixture lacks committed origins: %+v, %d", positions, want.Ingestion)
	}
	for _, position := range positions {
		want.Positions = append(want.Positions, inspectionPosition{fmt.Sprintf("%x", position.Origin), position.Seq})
	}
	if goParityFixtureDir(t) != "" {
		// Use a stable synthetic ID while keeping the observed order and sequence numbers.
		const syntheticSite = "01010101010101010101010101010101"
		fixture := want
		fixture.Positions = append([]inspectionPosition(nil), want.Positions...)
		for i := range fixture.Positions {
			if fixture.Positions[i].Origin == want.Site {
				fixture.Positions[i].Origin = syntheticSite
			}
		}
		fixture.Site = syntheticSite
		recordGoParity(t, "state.json", fixture)
	}
	assertSnapshot := func(args ...string) {
		t.Helper()
		output, err := run(args...)
		if err != nil {
			t.Fatalf("inspect: %s (%v)", output, err)
		}
		var got stateInspection
		if err := json.Unmarshal([]byte(output), &got); err != nil {
			t.Fatal(err, output)
		}
		if !reflect.DeepEqual(got, want) {
			t.Fatalf("Rust: %+v\nGo:   %+v", got, want)
		}
	}
	tx, err := store.DB.Begin()
	if err != nil {
		t.Fatal(err)
	}
	if _, err := tx.Exec("UPDATE peer_positions SET seq=800 WHERE origin=?", bytes.Repeat([]byte{0xab}, 16)); err != nil {
		_ = tx.Rollback()
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = tx.Rollback() })
	assertSnapshot(home)
	if err := tx.Rollback(); err != nil {
		t.Fatal(err)
	}
	if err := store.Close(); err != nil {
		t.Fatal(err)
	}
	before, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	assertSnapshot()
	after, err := os.ReadFile(path)
	if err != nil || !bytes.Equal(before, after) {
		t.Fatalf("inspection changed state.db: %v", err)
	}
	store, err = state.Open(home)
	if err != nil {
		t.Fatal(err)
	}
	if _, err := store.DB.Exec("UPDATE schema_meta SET version=?", want.Schema+1); err != nil {
		t.Fatal(err)
	}
	requireFailure(fmt.Sprintf("unsupported state schema %d", want.Schema+1))
	var version int64
	if err := store.Reader.QueryRow("SELECT version FROM schema_meta").Scan(&version); err != nil || version != want.Schema+1 {
		t.Fatalf("inspection changed schema: %d %v", version, err)
	}
	if _, err := store.DB.Exec("UPDATE schema_meta SET version=?", want.Schema-1); err != nil {
		t.Fatal(err)
	}
	requireFailure(fmt.Sprintf("unsupported state schema %d", want.Schema-1))
	if _, err := store.DB.Exec("DELETE FROM schema_meta"); err != nil {
		t.Fatal(err)
	}
	requireFailure("unsupported state schema")
}

func TestRustStateSelfcheckGoParity(t *testing.T) {
	host := rustHost(t)
	library := os.Getenv("AGENTPACK_RUST_DB")
	if library == "" {
		t.Skip("set AGENTPACK_RUST_DB to the real DB dylib")
	}
	isolateParityHomes(t, t.TempDir())
	home := t.TempDir()
	scratch := t.TempDir()
	t.Setenv("AGENTPACK_HOME", home)
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	t.Setenv("TMPDIR", scratch)
	t.Setenv("TEMP", scratch)
	t.Setenv("TMP", scratch)
	statePath := filepath.Join(home, "state.db")
	sentinel := []byte("state-selfcheck must leave existing state alone")
	if err := os.WriteFile(statePath, sentinel, 0600); err != nil {
		t.Fatal(err)
	}
	binary := filepath.Join(home, filepath.Base(host))
	copyParityFile(t, host, binary, 0700)
	run := func() ([]byte, error) {
		return exec.CommandContext(t.Context(), binary, "state-selfcheck").CombinedOutput()
	}
	if out, err := run(); err == nil || !bytes.Contains(out, []byte("no verified db pin")) {
		t.Fatalf("missing pin: %q, %v", out, err)
	}
	libPath := filepath.Join(home, "agentpack-libs", "db", "1.2.3", rustParityLibraryName("db"))
	if err := os.MkdirAll(filepath.Dir(libPath), 0700); err != nil {
		t.Fatal(err)
	}
	digest := sha256.Sum256(copyParityFile(t, library, libPath, 0700))
	pin := fmt.Sprintf(`{"abi_major":1,"libraries":[{"name":"db","version":"1.2.3","sha256":{"%s/%s":"%x"}}]}`, runtime.GOOS, runtime.GOARCH, digest)
	if err := os.WriteFile(filepath.Join(home, "release-manifest.json"), []byte(pin), 0600); err != nil {
		t.Fatal(err)
	}
	var goOutput bytes.Buffer
	runner := cli.Runner{Stdin: strings.NewReader(""), Stdout: &goOutput, Stderr: io.Discard}
	if code, err := runner.Execute(t.Context(), []string{"state-selfcheck"}); err != nil || code != 0 || goOutput.String() != "ok\n" {
		t.Fatalf("Go self-check: code=%d err=%v output=%q", code, err, goOutput.String())
	}
	if out, err := run(); err != nil || !bytes.Equal(out, goOutput.Bytes()) {
		t.Fatalf("Rust self-check: %q, %v", out, err)
	}
	if out, err := os.ReadFile(statePath); err != nil || !bytes.Equal(out, sentinel) {
		t.Fatalf("existing state changed: %q, %v", out, err)
	}
	for _, suffix := range []string{"-wal", "-shm"} {
		if _, err := os.Stat(statePath + suffix); !errors.Is(err, os.ErrNotExist) {
			t.Fatalf("existing state sidecar %q: %v", suffix, err)
		}
	}
	if files, err := os.ReadDir(scratch); err != nil || len(files) != 0 {
		t.Fatalf("scratch directory was not cleaned: %v, %v", files, err)
	}
	recordGoParity(t, "commands.json", []goParityCommand{
		{Args: []string{"state-selfcheck"}, Stdout: goOutput.String()},
	})
}

func TestRustStateCutoverStatusGoParity(t *testing.T) {
	host := rustHost(t)
	library := os.Getenv("AGENTPACK_RUST_DB")
	if library == "" {
		t.Skip("set AGENTPACK_RUST_DB to the real DB dylib")
	}
	isolateParityHomes(t, t.TempDir())
	root := t.TempDir()
	home := filepath.Join(root, "state é")
	binary := filepath.Join(root, filepath.Base(host))
	copyParityFile(t, host, binary, 0700)
	t.Setenv("AGENTPACK_HOME", home)
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	path := filepath.Join(home, "state.db")
	runRust := func(args ...string) (string, int) {
		t.Helper()
		var stdout, stderr bytes.Buffer
		command := exec.CommandContext(t.Context(), binary, append([]string{"state-cutover-status"}, args...)...)
		command.Stdout, command.Stderr = &stdout, &stderr
		if err := command.Run(); err != nil {
			var failure *exec.ExitError
			if !errors.As(err, &failure) || stderr.Len() == 0 {
				t.Fatalf("Rust command failed: %v, %q", err, stderr.String())
			}
			return stdout.String(), failure.ExitCode()
		}
		if stderr.Len() != 0 {
			t.Fatalf("unexpected Rust stderr: %q", stderr.String())
		}
		return stdout.String(), 0
	}
	var observations []goParityCommand
	compare := func(snapshot, want string, wantCode int, args ...string) {
		t.Helper()
		var stdout bytes.Buffer
		runner := cli.Runner{Stdin: strings.NewReader(""), Stdout: &stdout, Stderr: io.Discard}
		code, err := runner.Execute(t.Context(), append([]string{"state-cutover-status"}, args...))
		observations = append(observations, goParityCommand{Args: append([]string{"state-cutover-status"}, args...), ExitCode: code, Stdout: stdout.String(), State: snapshot})
		got, gotCode := runRust(args...)
		if (err != nil) != (wantCode != 0) || stdout.String() != want || code != wantCode || got != want || gotCode != wantCode {
			t.Fatalf("want stdout=%q exit=%d, Go stdout=%q exit=%d err=%v, Rust stdout=%q exit=%d", want, wantCode, stdout.String(), code, err, got, gotCode)
		}
	}
	compare("empty", "current\n", 0)
	compare("empty", "current\n", 0, "--")
	if _, err := os.Stat(home); !errors.Is(err, os.ErrNotExist) {
		t.Fatalf("missing-state check created a home: %v", err)
	}
	compare("empty", "", 2, "unexpected")
	store, err := state.Open(home)
	if err != nil {
		t.Fatal(err)
	}
	defer store.Close()
	if got, code := runRust(); got != "" || code != 2 {
		t.Fatalf("existing database accepted without a verified pin: %q, %d", got, code)
	}
	libPath := filepath.Join(root, "agentpack-libs", "db", "1.2.3", rustParityLibraryName("db"))
	if err := os.MkdirAll(filepath.Dir(libPath), 0700); err != nil {
		t.Fatal(err)
	}
	digest := sha256.Sum256(copyParityFile(t, library, libPath, 0700))
	pin := fmt.Sprintf(`{"abi_major":1,"libraries":[{"name":"db","version":"1.2.3","sha256":{"%s/%s":"%x"}}]}`, runtime.GOOS, runtime.GOARCH, digest)
	if err := os.WriteFile(filepath.Join(root, "release-manifest.json"), []byte(pin), 0600); err != nil {
		t.Fatal(err)
	}
	compare("current", "current\n", 0)
	if _, err := store.DB.Exec("CREATE VIEW crsql_site_id AS SELECT 1"); err != nil {
		t.Fatal(err)
	}
	compare("view", "current\n", 0)
	if _, err := store.DB.Exec("DROP VIEW crsql_site_id"); err != nil {
		t.Fatal(err)
	}
	tx, err := store.DB.Begin()
	if err != nil {
		t.Fatal(err)
	}
	defer tx.Rollback()
	if _, err := tx.Exec("CREATE TABLE crsql_site_id(site_id BLOB); UPDATE schema_meta SET version=1"); err != nil {
		t.Fatal(err)
	}
	compare("uncommitted", "current\n", 0)
	if err := tx.Commit(); err != nil {
		t.Fatal(err)
	}
	compare("legacy_live", "legacy\n", 0)
	if err := store.Close(); err != nil {
		t.Fatal(err)
	}
	before, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	compare("legacy", "legacy\n", 0)
	if after, err := os.ReadFile(path); err != nil || !bytes.Equal(before, after) {
		t.Fatalf("status check changed the database: %v", err)
	}
	if err := os.WriteFile(path, []byte("not a database"), 0600); err != nil {
		t.Fatal(err)
	}
	compare("malformed", "", 2)
	if err := os.Remove(path); err != nil {
		t.Fatal(err)
	}
	if err := os.Mkdir(path, 0700); err != nil {
		t.Fatal(err)
	}
	compare("directory", "", 2)
	if dir := goParityFixtureDir(t); dir != "" {
		// Keep only the schema the command reads, with no machine-specific state.
		path := filepath.Join(t.TempDir(), "input.sqlite")
		db, err := sql.Open("sqlite3", "file:"+url.PathEscape(filepath.ToSlash(path)))
		if err != nil {
			t.Fatal(err)
		}
		_, err = db.Exec("PRAGMA page_size=512; CREATE TABLE schema_meta(version); INSERT INTO schema_meta VALUES (75)")
		if err := errors.Join(err, db.Close()); err != nil {
			t.Fatal(err)
		}
		copyParityFile(t, path, filepath.Join(dir, "current.sqlite"), 0o600)
		recordGoParity(t, "commands.json", observations)
	}
}
