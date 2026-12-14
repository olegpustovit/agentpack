package state

import (
	"database/sql"
	"errors"
	"fmt"
	"os"
	"os/exec"
	"sync"
	"testing"
)

const rotationCredential = "fake-rotation"

func rotationCell(generation int64) string {
	return fmt.Sprintf("{\"generation\":%d,\"seal_format\":1,\"seal_revision\":%d,\"sealed_payload\":\"ZmFrZQ==\"}", generation, generation)
}

func openRotationStore(t *testing.T, home string) *Store {
	t.Helper()
	store, err := Open(home)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = store.Close() })
	return store
}

func prepareRotationFixture(t *testing.T, store *Store) {
	t.Helper()
	ctx := t.Context()
	var table bool
	if err := store.Reader.QueryRowContext(ctx, "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name IN ('mcp_rotation_reservations','mcp_rotation_commits'))").Scan(&table); err != nil || table {
		t.Fatalf("ordinary startup prepared reservations: %t %v", table, err)
	}
	if err := store.Credentials().PrepareMCPRotations(ctx); err != nil {
		t.Fatal(err)
	}
	executeSQL(t, store, "INSERT INTO mcp_credentials(id,kind,state) VALUES (?,'oauth',?)", rotationCredential, rotationCell(1))
}

func TestMCPRotationCrashHelper(t *testing.T) {
	home := os.Getenv("AGENTPACK_TEST_MCP_ROTATION_HOME")
	if home == "" {
		return
	}
	store := openRotationStore(t, home)
	c := store.Credentials()
	r, err := c.ReserveMCPRotation(t.Context(), rotationCredential, 1, 7)
	if err != nil {
		t.Fatal(err)
	}
	if os.Getenv("AGENTPACK_TEST_MCP_ROTATION_DISPATCH") == "1" {
		if err := c.DispatchMCPRotation(t.Context(), r); err != nil {
			t.Fatal(err)
		}
	}
	os.Exit(42)
}

func TestMCPRotationSurvivesProcessExitAndGoReopen(t *testing.T) {
	for _, phase := range []struct{ name, dispatch string }{{"before dispatch", "0"}, {"before provider response", "1"}} {
		t.Run(phase.name, func(t *testing.T) {
			ctx := t.Context()
			home := t.TempDir()
			store := openRotationStore(t, home)
			prepareRotationFixture(t, store)
			if err := store.Close(); err != nil {
				t.Fatal(err)
			}
			child := exec.CommandContext(ctx, os.Args[0], "-test.run=^TestMCPRotationCrashHelper$")
			child.Env = append(os.Environ(), "AGENTPACK_TEST_MCP_ROTATION_HOME="+home, "AGENTPACK_TEST_MCP_ROTATION_DISPATCH="+phase.dispatch)
			output, err := child.CombinedOutput()
			var exit *exec.ExitError
			if !errors.As(err, &exit) || exit.ExitCode() != 42 {
				t.Fatalf("child did not exit abruptly: %v\n%s", err, output)
			}
			t.Setenv("AGENTPACK_IMPL_DB", "go")
			store = openRotationStore(t, home)
			c := store.Credentials()
			r, err := c.MCPRotation(ctx, rotationCredential)
			if err != nil || r.Generation != 1 || r.MembershipEpoch != 7 || r.OperationID == "" || r.Dispatched != (phase.dispatch == "1") {
				t.Fatalf("lost reservation on reopen: %+v %v", r, err)
			}
			if _, err := c.ReserveMCPRotation(ctx, rotationCredential, 1, 8); !errors.Is(err, ErrMCPRotationConflict) {
				t.Fatalf("new epoch ignored unresolved reservation: %v", err)
			}
			if phase.dispatch == "0" {
				if err := c.CancelMCPRotation(ctx, r); err != nil {
					t.Fatal(err)
				}
				replacement, err := c.ReserveMCPRotation(ctx, rotationCredential, 1, 8)
				if err != nil || replacement.OperationID == r.OperationID {
					t.Fatalf("retry reused the abandoned attempt: %v", err)
				}
				if err := c.DispatchMCPRotation(ctx, r); !errors.Is(err, ErrMCPRotationConflict) {
					t.Fatalf("abandoned attempt dispatched: %v", err)
				}
				return
			}
			if err := c.CancelMCPRotation(ctx, r); !errors.Is(err, ErrMCPRotationConflict) {
				t.Fatalf("unknown outcome was canceled: %v", err)
			}
			if err := c.DispatchMCPRotation(ctx, r); !errors.Is(err, ErrMCPRotationConflict) {
				t.Fatalf("unknown outcome was redispatched: %v", err)
			}
			if err := c.CommitMCPRotation(ctx, r, "{}", func(MCPCredential, MCPCredential) (string, error) { return rotationCell(1), nil }); err == nil {
				t.Fatal("committed a result without advancing the generation")
			}
			executeSQL(t, store, "CREATE TRIGGER test_fail_rotation BEFORE UPDATE ON mcp_credentials BEGIN SELECT RAISE(IGNORE); END")
			seal := func(previous, next MCPCredential) (string, error) {
				if previous.State != rotationCell(1) || next.ID != rotationCredential || next.Client != "" {
					t.Fatal("commit changed credential identity or client")
				}
				return rotationCell(2), nil
			}
			if err := c.CommitMCPRotation(ctx, r, "{}", seal); err == nil {
				t.Fatal("committed despite rejected credential update")
			}
			if pending, err := c.MCPRotation(ctx, rotationCredential); err != nil || pending != r {
				t.Fatalf("failed commit consumed unknown outcome: %+v %v", pending, err)
			}
			executeSQL(t, store, "DROP TRIGGER test_fail_rotation")
			executeSQL(t, store, "CREATE TRIGGER test_fail_receipt BEFORE INSERT ON mcp_rotation_commits BEGIN SELECT RAISE(ABORT, 'fake receipt failure'); END")
			if err := c.CommitMCPRotation(ctx, r, "{}", seal); err == nil {
				t.Fatal("credential committed without its receipt")
			}
			if row, err := c.MCP(ctx, rotationCredential); err != nil || row.State != rotationCell(1) {
				t.Fatalf("receipt failure changed credential: %v", err)
			}
			if pending, err := c.MCPRotation(ctx, rotationCredential); err != nil || pending != r {
				t.Fatalf("receipt failure consumed reservation: %v", err)
			}
			executeSQL(t, store, "DROP TRIGGER test_fail_receipt")
			if err := c.CommitMCPRotation(ctx, r, "{}", seal); err != nil {
				t.Fatal(err)
			}
			if row, err := c.MCP(ctx, rotationCredential); err != nil || row.State != rotationCell(2) {
				t.Fatalf("reconciled credential was not committed: %v", err)
			}
			if _, err := c.MCPRotation(ctx, rotationCredential); !errors.Is(err, sql.ErrNoRows) {
				t.Fatalf("committed reservation still present: %v", err)
			}
			if err := c.CommitMCPRotation(ctx, r, "{}", seal); !errors.Is(err, ErrMCPRotationConflict) {
				t.Fatalf("committed twice: %v", err)
			}
			var count int
			if err := store.Reader.QueryRowContext(ctx, "SELECT count(*) FROM sync_log WHERE \"table\" IN ('mcp_rotation_reservations','mcp_rotation_commits')").Scan(&count); err != nil || count != 0 {
				t.Fatalf("local journal entered mesh log: %d %v", count, err)
			}
			version, err := replicationVersion(ctx, store.Reader)
			if err != nil || version != ReplicationVersion {
				t.Fatalf("staging changed mesh wire version: %d %v", version, err)
			}
		})
	}
}

func TestMCPRotationCompetingConnectionsAndSupersedingLogin(t *testing.T) {
	ctx := t.Context()
	home := t.TempDir()
	a := openRotationStore(t, home)
	prepareRotationFixture(t, a)
	b := openRotationStore(t, home)
	race := func(attempt func(Credentials) error) {
		t.Helper()
		start := make(chan struct{})
		results := make(chan error, 2)
		var group sync.WaitGroup
		for _, c := range []Credentials{a.Credentials(), b.Credentials()} {
			group.Go(func() { <-start; results <- attempt(c) })
		}
		close(start)
		group.Wait()
		close(results)
		wins := 0
		for err := range results {
			if err == nil {
				wins++
			} else if !errors.Is(err, ErrMCPRotationConflict) {
				t.Fatal(err)
			}
		}
		if wins != 1 {
			t.Fatalf("got %d winning transitions, want one", wins)
		}
	}
	race(func(c Credentials) error { _, err := c.ReserveMCPRotation(ctx, rotationCredential, 1, 7); return err })
	c := a.Credentials()
	r, err := c.MCPRotation(ctx, rotationCredential)
	if err != nil {
		t.Fatal(err)
	}
	stale := r
	stale.MembershipEpoch++
	if err := c.DispatchMCPRotation(ctx, stale); !errors.Is(err, ErrMCPRotationConflict) {
		t.Fatalf("accepted stale epoch: %v", err)
	}
	race(func(c Credentials) error { return c.DispatchMCPRotation(ctx, r) })
	executeSQL(t, b, "UPDATE mcp_credentials SET state=? WHERE id=?", rotationCell(2), rotationCredential)
	seal := func(previous, next MCPCredential) (string, error) {
		if previous.State != rotationCell(2) || next.Client != "fake-new-login" {
			return "", errors.New("wrong login recovery input")
		}
		return rotationCell(3), nil
	}
	if err := c.CommitMCPRotation(ctx, r, "{}", seal); !errors.Is(err, ErrMCPRotationCredentialChanged) {
		t.Fatalf("stale provider result overwrote newer generation: %v", err)
	}
	if err := c.SupersedeMCPRotation(ctx, r, "", "{}", seal); err == nil {
		t.Fatal("allowed recovery without a login")
	}
	race(func(c Credentials) error { return c.SupersedeMCPRotation(ctx, r, "fake-new-login", "{}", seal) })
	if row, err := c.MCP(ctx, rotationCredential); err != nil || row.State != rotationCell(3) || row.Client != "" {
		t.Fatalf("login recovery did not commit sealed state: %v", err)
	}
}
