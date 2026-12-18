//go:build linux || darwin

package integration

import (
	"bytes"
	"context"
	"crypto/sha256"
	"errors"
	"io"
	"os"
	"os/exec"
	"path/filepath"
	"reflect"
	"slices"
	"strings"
	"syscall"
	"testing"
	"time"

	"github.com/creack/pty"
	"github.com/olegpustovit/agentpack/internal/state"
	"golang.org/x/crypto/bcrypt"
	"golang.org/x/term"
)

func TestRustGatewayUsersGoParity(t *testing.T) {
	host := rustHost(t)
	library := os.Getenv("AGENTPACK_RUST_DB")
	if library == "" {
		t.Skip("set AGENTPACK_RUST_DB to the real DB dylib")
	}
	root := t.TempDir()
	goHome, rustHome := filepath.Join(root, "go"), filepath.Join(root, "rust")
	native := installBrowserParity(t, root, host, library)
	reference := filepath.Join(root, "agentpack-go")
	build := exec.CommandContext(t.Context(), "go", "build", "-tags", "agentpack_integration", "-o", reference, "./cmd/agentpack")
	build.Dir = ".."
	if output, err := build.CombinedOutput(); err != nil {
		t.Fatalf("build Go account command: %v %s", err, output)
	}
	store, err := state.Open(goHome)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = store.Close() })
	epoch := time.Now().Add(time.Hour).UnixMilli()
	if _, err := store.DB.Exec("INSERT INTO mesh_settings(key,value) VALUES('account_epoch',?)", epoch); err != nil {
		t.Fatal(err)
	}
	if err := store.Close(); err != nil {
		t.Fatal(err)
	}
	if err := os.Mkdir(rustHome, 0700); err != nil {
		t.Fatal(err)
	}
	copyParityFile(t, filepath.Join(goHome, "state.db"), filepath.Join(rustHome, "state.db"), 0600)

	type implementation struct{ binary, home string }
	both := []implementation{{reference, goHome}, {native, rustHome}}
	const old = "exact initial fixture password"
	const replacement = "fixture updated password"
	add := []string{"gateway", "user", "add", "Member@Example.COM"}
	passwd := []string{"gateway", "passwd", "MEMBER@example.com"}
	disable := []string{"gateway", "user", "disable", "mEmBer@example.com"}
	list := []string{"gateway", "user", "list"}
	var observations []map[string]any
	compare := func(args, passwords []string, stdout string, status int, reason string) {
		t.Helper()
		for _, impl := range both {
			got := runParityAccount(t, impl.binary, impl.home, args, passwords)
			var exit *exec.ExitError
			code := 0
			if errors.As(got.err, &exit) {
				code = exit.ExitCode()
			} else if got.err != nil {
				t.Fatal(got.err)
			}
			if got.stdout != stdout || code != status {
				t.Fatalf("%s %v gave exit %d and stdout %q, wanted %d and %q (%s)", filepath.Base(impl.binary), args, code, got.stdout, status, stdout, got.stderr)
			}
			prompts := ""
			if len(passwords) != 0 {
				prompts = "Password: \nConfirm password: \n"
			}
			if !strings.HasPrefix(got.stderr, prompts) {
				t.Fatalf("%s %v did not issue both prompts: %q", filepath.Base(impl.binary), args, got.stderr)
			}
			message := strings.TrimSpace(strings.TrimPrefix(got.stderr, prompts))
			if impl.binary == reference {
				message = strings.TrimSuffix(strings.TrimSpace(strings.TrimPrefix(message, "ERROR")), ".")
			} else {
				message = strings.TrimPrefix(message, "ap-host: ")
			}
			message = strings.TrimPrefix(strings.ToLower(message), "add user: sqlite3: constraint failed: ")
			if message != strings.ToLower(reason) {
				t.Fatalf("%s %v: stderr %q, wanted %q", filepath.Base(impl.binary), args, message, reason)
			}
			if impl.binary == reference && goParityFixtureDir(t) != "" {
				inputs := make([]string, len(passwords))
				for i, password := range passwords {
					inputs[i] = map[string]string{old: "initial", replacement: "replacement", "short": "short"}[password]
					if inputs[i] == "" {
						t.Fatal("unexpected fixture password")
					}
				}
				observations = append(observations, map[string]any{"args": args, "inputs": inputs, "stdout": got.stdout, "exit_code": code, "message": message})
			}
		}
	}
	compare(list, nil, "", 0, "")
	compare(add, nil, "", 1, "password entry requires an interactive terminal")
	compare(add, []string{old, old}, "", 1, "claim the gateway before adding users")
	for _, impl := range both {
		withAccountDB(t, impl.home, func(store *state.Store) {
			if _, err := store.DB.Exec("INSERT INTO users(email,role,incarnation) VALUES ('owner@example.com','owner','fixture-owner')"); err != nil {
				t.Fatal(err)
			}
		})
	}
	compare(add, []string{old, old}, "Saved account Member@Example.COM\n", 0, "")
	compare(add, []string{old, old}, "", 1, "UNIQUE constraint failed: users.email")
	compare(list, nil, "member@example.com\tmember\tdisabled=false\nowner@example.com\towner\tdisabled=false\n", 0, "")
	for _, impl := range both {
		withAccountDB(t, impl.home, func(store *state.Store) {
			assertAccountState(t, store, old, false, epoch, 0, []string{"insert"})
			for _, user := range []string{"member@example.com", "owner@example.com"} {
				hash := sha256.Sum256([]byte(user))
				if _, err := store.DB.Exec("INSERT INTO auth_sessions(token_hash,email,created_at,expires_at,session_epoch) VALUES(?,?,?,?,?)", hash[:], user, epoch+777, epoch+7777, epoch); err != nil {
					t.Fatal(err)
				}
			}
		})
	}
	compare(passwd, []string{replacement, old}, "", 1, "passwords do not match")
	compare(passwd, []string{"short", "short"}, "", 1, "password must contain 12 to 72 bytes")
	if got := runParityAccount(t, native, rustHome, passwd, []string{"\x03"}); got.err == nil || got.stdout != "" {
		t.Fatalf("interrupted password entry returned stdout %q (%v)", got.stdout, got.err)
	}
	for _, impl := range both {
		withAccountDB(t, impl.home, func(store *state.Store) {
			assertAccountState(t, store, old, false, epoch, 1, []string{"insert"})
		})
	}
	compare(passwd, []string{replacement, replacement}, "Saved account MEMBER@example.com\n", 0, "")
	for _, impl := range both {
		withAccountDB(t, impl.home, func(store *state.Store) {
			assertAccountState(t, store, replacement, false, epoch+778, 0, []string{"insert", "update"})
			var batches int
			if err := store.DB.QueryRow(`SELECT count(DISTINCT batch) FROM sync_log WHERE "table"='users' AND "column" IN ('password_hash','sessions_valid_after') AND op='update' AND pk=CAST(json_array('member@example.com') AS BLOB)`).Scan(&batches); err != nil || batches != 1 {
				t.Fatalf("password and session revocation captured in %d batches (%v)", batches, err)
			}
			hash := sha256.Sum256([]byte("replacement session"))
			if _, err := store.DB.Exec("INSERT INTO auth_sessions(token_hash,email,created_at,expires_at,session_epoch) VALUES(?,'member@example.com',?,?,?)", hash[:], epoch+780, epoch+7777, epoch+778); err != nil {
				t.Fatal(err)
			}
		})
	}
	compare(disable, nil, "Disabled mEmBer@example.com\n", 0, "")
	compare([]string{"gateway", "user", "disable", "missing@example.com"}, nil, "", 1, "user not found")
	compare(list, nil, "member@example.com\tmember\tdisabled=true\nowner@example.com\towner\tdisabled=false\n", 0, "")
	for _, impl := range both {
		withAccountDB(t, impl.home, func(store *state.Store) {
			assertAccountState(t, store, replacement, true, epoch+781, 0, []string{"insert", "update"})
			var ownerSessions int
			if err := store.DB.QueryRow("SELECT count(*) FROM auth_sessions WHERE email='owner@example.com'").Scan(&ownerSessions); err != nil || ownerSessions != 1 {
				t.Fatalf("member changes affected the owner session: %d (%v)", ownerSessions, err)
			}
		})
	}
	recordGoParity(t, "commands.json", observations)
}

func withAccountDB(t *testing.T, home string, use func(*state.Store)) {
	t.Helper()
	store, err := state.Open(home)
	if err != nil {
		t.Fatal(err)
	}
	defer store.Close()
	use(store)
}

func assertAccountState(t *testing.T, store *state.Store, password string, disabled bool, epoch int64, sessions int, expectedOps []string) {
	t.Helper()
	const email = "member@example.com"
	var hash, role, incarnation string
	var savedDisabled bool
	var savedEpoch int64
	if err := store.DB.QueryRow("SELECT password_hash,role,incarnation,disabled,sessions_valid_after FROM users WHERE email=?", email).Scan(&hash, &role, &incarnation, &savedDisabled, &savedEpoch); err != nil {
		t.Fatal(err)
	}
	if bcrypt.CompareHashAndPassword([]byte(hash), []byte(password)) != nil || role != "member" || len(incarnation) != 32 || savedDisabled != disabled || savedEpoch != epoch {
		t.Fatalf("unexpected member state: %s %t %d", role, savedDisabled, savedEpoch)
	}
	var savedSessions int
	if err := store.DB.QueryRow("SELECT count(*) FROM auth_sessions WHERE email=?", email).Scan(&savedSessions); err != nil || savedSessions != sessions {
		t.Fatalf("session count %d want %d (%v)", savedSessions, sessions, err)
	}
	rows, err := store.DB.Query(`SELECT op FROM sync_log WHERE "table"='users' AND "column"='password_hash' AND pk=CAST(json_array(?) AS BLOB) ORDER BY id`, email)
	if err != nil {
		t.Fatal(err)
	}
	defer rows.Close()
	var ops []string
	for rows.Next() {
		var op string
		if err := rows.Scan(&op); err != nil {
			t.Fatal(err)
		}
		ops = append(ops, op)
	}
	if rows.Err() != nil || !slices.Equal(ops, expectedOps) {
		t.Fatalf("captured password operations %v, want %v (%v)", ops, expectedOps, rows.Err())
	}
}

type parityPasswordPrompt struct {
	buffer bytes.Buffer
	seen   chan struct{}
	count  int
}

func (p *parityPasswordPrompt) Write(data []byte) (int, error) {
	n, err := p.buffer.Write(data)
	labels := []string{"Password: ", "Confirm password: "}
	if p.count < len(labels) && strings.Contains(p.buffer.String(), labels[p.count]) {
		p.count++
		p.seen <- struct{}{}
	}
	return n, err
}

type parityAccountResult struct {
	stdout, stderr string
	err            error
}

func runParityAccount(t *testing.T, binary, home string, args, passwords []string) parityAccountResult {
	t.Helper()
	ctx, cancel := context.WithTimeout(t.Context(), 15*time.Second)
	defer cancel()
	cmd := exec.CommandContext(ctx, binary, args...)
	cmd.Env = append(os.Environ(), "AGENTPACK_HOME="+home, "AGENTPACK_IMPL_DB=go", "NO_COLOR=1")
	var stdout bytes.Buffer
	stderr := parityPasswordPrompt{seen: make(chan struct{}, 2)}
	cmd.Stdout, cmd.Stderr = &stdout, &stderr
	if len(passwords) == 0 {
		err := cmd.Run()
		return parityAccountResult{stdout.String(), stderr.buffer.String(), err}
	}
	master, slave, err := pty.Open()
	if err != nil {
		t.Fatal(err)
	}
	defer master.Close()
	defer slave.Close()
	original, err := term.GetState(int(slave.Fd()))
	if err != nil {
		t.Fatal(err)
	}
	cmd.Stdin = slave
	// macOS revokes a controlling PTY when its session leader exits, before the restoration check.
	cmd.SysProcAttr = &syscall.SysProcAttr{Setsid: true}
	if err := cmd.Start(); err != nil {
		t.Fatal(err)
	}
	defer func() { _ = cmd.Process.Kill(); _ = cmd.Wait() }()
	tty := make(chan string, 1)
	go func() {
		data, _ := io.ReadAll(master)
		tty <- string(data)
	}()
	for _, password := range passwords {
		select {
		case <-stderr.seen:
		case <-ctx.Done():
			t.Fatalf("%s did not ask for password input", filepath.Base(binary))
		}
		for {
			current, err := term.GetState(int(slave.Fd()))
			if err != nil {
				t.Fatal(err)
			}
			if !reflect.DeepEqual(original, current) {
				break
			}
			select {
			case <-ctx.Done():
				t.Fatal("terminal mode did not change for password entry")
			case <-time.After(time.Millisecond):
			}
		}
		input := password
		if input != "\x03" {
			input += "\n"
		}
		if _, err := io.WriteString(master, input); err != nil {
			t.Fatal(err)
		}
	}
	result := cmd.Wait()
	if current, err := term.GetState(int(slave.Fd())); err != nil || !reflect.DeepEqual(original, current) {
		t.Fatalf("password entry did not restore terminal mode: %v", err)
	}
	_ = slave.Close()
	select {
	case terminalOutput := <-tty:
		for _, password := range passwords {
			if strings.Contains(terminalOutput+stdout.String()+stderr.buffer.String(), password) {
				t.Fatal("password was echoed")
			}
		}
	case <-ctx.Done():
		t.Fatal("password terminal did not close")
	}
	return parityAccountResult{stdout.String(), stderr.buffer.String(), result}
}
