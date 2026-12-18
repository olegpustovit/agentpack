package integration

import (
	"compress/gzip"
	"encoding/json"
	"io"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"

	"github.com/olegpustovit/agentpack/internal/cli"
	"github.com/olegpustovit/agentpack/internal/sqlite"
	"github.com/olegpustovit/agentpack/internal/state"
)

func TestRustMainGoParity(t *testing.T) {
	library := os.Getenv("AGENTPACK_RUST_DB")
	if library == "" {
		t.Skip("requires pinned DB")
	}
	binary := installBrowserParity(t, t.TempDir(), rustHost(t), library)
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	var observations []goParityCommand
	var recordedRoles []any
	for _, rust := range []bool{false, true} {
		home := t.TempDir()
		t.Setenv("AGENTPACK_HOME", home)
		store, err := state.Open(home)
		if err != nil {
			t.Fatal(err)
		}
		defer store.Close()
		if err = store.BindNode(t.Context(), "new-main"); err != nil {
			t.Fatal(err)
		}
		nextState := ""
		run := func(input string, success bool, want string, args ...string) {
			t.Helper()
			args = append([]string{"gateway", "main"}, args...)
			var out, stderr strings.Builder
			if rust {
				cmd := exec.CommandContext(t.Context(), binary, args...)
				cmd.Stdin = strings.NewReader(input)
				cmd.Stdout = &out
				cmd.Stderr = &stderr
				err = cmd.Run()
			} else {
				runner := cli.Runner{Stdin: strings.NewReader(input), Stdout: &out, Stderr: &stderr}
				var code int
				code, err = runner.Execute(t.Context(), args)
				observations = append(observations, goParityCommand{Args: args, ExitCode: code, Stdout: out.String(), Stdin: input, State: nextState})
			}
			nextState = ""
			if (err == nil) != success || strings.TrimSpace(out.String()) != want {
				t.Fatalf("rust=%t %v: got %q %v %s", rust, args, out.String(), err, stderr.String())
			}
		}
		run("", true, "none · archive not ready")
		run("", true, "This machine is the main gateway.", "set")
		run("", true, "This machine is the main gateway.", "set")
		if _, err = store.DB.Exec("UPDATE mesh_settings SET value='old-main' WHERE key IN ('main_node','archive_node')"); err != nil {
			t.Fatal(err)
		}
		nextState = "old-main"
		run("cancel\n", false, "", "set")
		run("", true, "old-main · archive ready")
		run("switch\n", true, "This machine is the main gateway.", "set")
		roles, err := store.Main(t.Context())
		if err != nil || roles.MainNode != "new-main" || roles.ArchiveNode != "old-main" || roles.Epoch != 2 {
			t.Fatalf("rust=%t roles=%+v %v", rust, roles, err)
		}
		if !rust {
			recordedRoles = []any{roles.MainNode, roles.ArchiveNode, roles.Epoch}
		}
		nextState = "check-roles"
		run("", false, "", "archive-ready")
		run("", true, "Archive ready on the main gateway.", "archive-ready", "--empty")
		run("", true, "Archive ready on the main gateway.", "archive-ready")
		if _, err = store.DB.Exec("INSERT INTO sessions(id,archived_at,archived_seq) VALUES ('missing',1,2)"); err != nil {
			t.Fatal(err)
		}
		nextState = "missing-session"
		run("", false, "", "archive-ready")
		run("", false, "", "archive-ready", "--empty")
	}
	recordGoParity(t, "commands.json", observations)
	recordGoParity(t, "roles.json", recordedRoles)
}

func TestRustStateUpgradeGoParity(t *testing.T) {
	library := os.Getenv("AGENTPACK_RUST_DB")
	if library == "" {
		t.Skip("requires pinned DB")
	}
	binary := installBrowserParity(t, t.TempDir(), rustHost(t), library)
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	check := func(err error) {
		t.Helper()
		if err != nil {
			t.Fatal(err)
		}
	}
	f, err := os.Open("../internal/state/testdata/crr-v58.db.gz")
	check(err)
	defer f.Close()
	reader, err := gzip.NewReader(f)
	check(err)
	defer reader.Close()
	data, err := io.ReadAll(reader)
	check(err)
	const readUpgrade = `SELECT json_array((SELECT quick_check FROM pragma_quick_check),(SELECT version FROM schema_meta),
 (SELECT title FROM sessions WHERE id='old'),(SELECT body FROM conversation_events WHERE session_id='old'),
 (SELECT id FROM archive_edits),(SELECT hex(pk) FROM archive_event_clocks),
 (SELECT count(*) FROM sqlite_schema WHERE name GLOB '*crsql*'),(SELECT count(*) FROM sync_log WHERE "table"='users' AND op='seed_delete'))`
	var want string
	for _, rust := range []bool{false, true} {
		home := t.TempDir()
		t.Setenv("AGENTPACK_HOME", home)
		check(os.WriteFile(filepath.Join(home, "state.db"), data, 0600))
		if rust {
			cmd := exec.CommandContext(t.Context(), binary, "gateway", "main")
			if output, err := cmd.CombinedOutput(); err != nil {
				t.Fatal(err, string(output))
			}
		}
		store, err := state.Open(home)
		check(err)
		defer store.Close()
		var got string
		check(store.Reader.QueryRow(readUpgrade).Scan(&got))
		if rust && got != want {
			t.Fatalf("Go %s Rust %s", want, got)
		}
		want = got
	}
	recordGoParity(t, "state.json", struct {
		SQL   string          `json:"sql"`
		Value json.RawMessage `json:"value"`
	}{readUpgrade, json.RawMessage(want)})
	t.Run("deferred_archive_rollback", func(t *testing.T) {
		const blocked = "finish deferred archive changes on the previous release before upgrading"
		for _, rust := range []bool{false, true} {
			home := t.TempDir()
			t.Setenv("AGENTPACK_HOME", home)
			path := filepath.Join(home, "state.db")
			if err := os.WriteFile(path, data, 0600); err != nil {
				t.Fatal(err)
			}
			before, err := sqlite.OpenPlain(path, sqlite.PlainOptions{})
			if err != nil {
				t.Fatal(err)
			}
			_, err = before.Exec("INSERT INTO sync_deferred(peer,version,sessions,changes) VALUES(X'01',1,'[]','[]')")
			closeErr := before.Close()
			if err != nil || closeErr != nil {
				t.Fatalf("seed a deferred change: %v, %v", err, closeErr)
			}
			var failure string
			if rust {
				output, err := exec.CommandContext(t.Context(), binary, "gateway", "main").CombinedOutput()
				if err == nil {
					t.Fatal("Rust migrated a home with a deferred archive change")
				}
				failure = string(output)
			} else {
				store, err := state.Open(home)
				if err == nil {
					store.Close()
					t.Fatal("Go migrated a home with a deferred archive change")
				}
				failure = err.Error()
			}
			if !strings.Contains(failure, blocked) {
				t.Fatalf("wrong refusal: %s", failure)
			}
			after, err := sqlite.OpenPlain(path, sqlite.PlainOptions{ReadOnly: true})
			if err != nil {
				t.Fatal(err)
			}
			t.Cleanup(func() { after.Close() })
			var version, deferred, log int
			err = after.QueryRow("SELECT (SELECT version FROM schema_meta), (SELECT count(*) FROM sync_deferred), (SELECT count(*) FROM sqlite_schema WHERE name='sync_log')").Scan(&version, &deferred, &log)
			if err != nil || version != 58 || deferred != 1 || log != 0 {
				t.Fatalf("migration rollback: version=%d deferred=%d sync_log=%d err=%v", version, deferred, log, err)
			}
		}
	})
}
