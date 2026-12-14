package native

import (
	"bytes"
	"encoding/base64"
	"fmt"
	"os"
	"path/filepath"
	"runtime"
	"testing"
)

func TestGoAgentSignInDelivery(t *testing.T) {
	checkAgentSignInDelivery(t, SecretCodec{}, SecretCodec{})
}

func checkAgentSignInDelivery(t *testing.T, writer, reader SecretCodec) {
	t.Helper()
	const first = `{"token":"fake-local-sign-in"}`
	const updated = `{"token":"fake-replicated-sign-in"}`
	const raced = `{"token":"fake-harness-replacement"}`
	wire := []byte(fmt.Sprintf(`{"data":%q,"rev":5,"modified":12,"node":"peer"}`, base64.StdEncoding.EncodeToString([]byte(updated))))
	signIn, err := DecodeAgentSignIn(wire)
	if err != nil {
		t.Fatal(err)
	}
	if err := signIn.WriteLegacy(func(got []byte) error {
		if !bytes.Equal(wire, got) {
			t.Error("legacy agent sign-in wire changed")
		}
		return nil
	}); err != nil {
		t.Fatal(err)
	}
	key := [32]byte{49, 3}
	record := SecretRecord{Table: "agent_credentials", Account: "mesh", Row: "agy/auth.json", Revision: 7}
	sealed, signedIn, err := writer.SealAgentSignIn(record, &key, signIn)
	if err != nil || !signedIn || bytes.Contains(sealed, []byte(updated)) || bytes.Contains(sealed, wire) {
		t.Fatalf("seal agent sign-in: %v", err)
	}
	wrong := record
	wrong.Row = "codex/auth.json"
	if _, err := reader.OpenAgentSignIn(wrong, &key, sealed); err == nil {
		t.Fatal("an agent could open another harness's sign-in")
	}
	if signIn, err = reader.OpenAgentSignIn(record, &key, sealed); err != nil || signIn.Rev != 5 || signIn.Modified != 12 || signIn.Node != "peer" {
		t.Fatalf("open previous-format sign-in: %v", err)
	}
	path := filepath.Join(t.TempDir(), "auth.json")
	write := func(body string) {
		t.Helper()
		if err := os.WriteFile(path, []byte(body), 0o600); err != nil {
			t.Fatal(err)
		}
	}
	read := func(wantPath, want string) {
		t.Helper()
		if data, err := os.ReadFile(wantPath); err != nil || string(data) != want {
			t.Fatalf("unexpected fixture file: %v", err)
		}
	}
	write(first)
	local, readable, err := ReadAgentSignIn(path)
	if err != nil || !readable || !local.Present() {
		t.Fatalf("snapshot local sign-in: %v", err)
	}
	write(raced)
	if installed, err := signIn.Install(path, local, false); err != nil || installed {
		t.Fatalf("install overwrote a local harness update: %v", err)
	}
	read(path, raced)
	write(first)
	if installed, err := signIn.Install(path, local, true); err != nil || !installed {
		t.Fatalf("install shared sign-in: %v", err)
	}
	read(path, updated)
	read(path+".bak", first)
	if runtime.GOOS != "windows" {
		for _, name := range []string{path, path + ".bak"} {
			if info, err := os.Stat(name); err != nil || info.Mode().Perm() != 0o600 {
				t.Fatalf("sign-in file is not private: %v", err)
			}
		}
	}
}
