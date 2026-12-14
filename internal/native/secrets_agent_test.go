package native

import (
	"bytes"
	"encoding/base64"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"testing"
)

func TestGoAgentSignInDelivery(t *testing.T) {
	checkAgentSignInDelivery(t, SecretCodec{}, SecretCodec{})
	checkAgentSignInDataParity(t, SecretCodec{})
}

func checkAgentSignInDataParity(t *testing.T, codec SecretCodec) {
	t.Helper()
	bytesFixture := make([]byte, 256)
	for i := range bytesFixture {
		bytesFixture[i] = byte(i)
	}
	for _, data := range []string{
		`""`, `"Zg=="`, `"Zm8="`, `"Zm9v"`, `"Zh=="`, `"Zm9="`,
		`"\u005am9v"`, `"Zm\r\n9v"`, `[102,111,111]`, `null`,
		`"Zg="`, `"Zg=Z"`, `"Zg======"`, `"ZG_9"`, `"Zg´"`,
		`"Zg==","data":[null,111]`, `"Zg==","data":null`, `null,"data":"Zg=="`,
		fmt.Sprintf("%q", base64.StdEncoding.EncodeToString(bytesFixture)),
	} {
		cell := []byte(fmt.Sprintf(`{"data":%s,"rev":5,"modified":12,"node":"peer"}`, data))
		want, goErr := DecodeAgentSignIn(cell)
		got, nativeErr := codec.decodeAgentSignIn(cell)
		if (nativeErr == nil) != (goErr == nil) || got.Present() != want.Present() || !got.Same(want) ||
			got.Rev != want.Rev || got.Modified != want.Modified || got.Node != want.Node {
			t.Fatalf("agent sign-in decode differs for synthetic data %s: Go %v, candidate %v", data, goErr, nativeErr)
		}
	}
}

func TestAgentSignInDecodeFailsClosedAndPreservesLegacyForms(t *testing.T) {
	calls := 0
	codec := SecretCodec{agentSignInDecode: func([]byte) ([]byte, error) {
		calls++
		return nil, errors.New("synthetic native failure")
	}}
	record := SecretRecord{Table: "agent_credentials", Account: "mesh", Row: "agy/auth.json", Revision: 7}
	key := [32]byte{49, 3}
	sealed, err := (SecretCodec{}).Seal(record, &key, []byte(`{"data":"Zm9v"}`))
	if err != nil {
		t.Fatal(err)
	}
	if got, err := codec.OpenAgentSignIn(record, &key, sealed); err == nil || got.Present() || calls != 1 {
		t.Fatal("an advertised decoder failure returned a Go-decoded credential")
	}
	long := strings.Repeat("AAAA", base64.StdEncoding.EncodedLen(agentCredentialLimit)/4+1)
	for _, data := range []string{`"\u005am9v"`, `[102,111,111]`, fmt.Sprintf("%q", long)} {
		if got, err := codec.decodeAgentSignIn([]byte(`{"data":` + data + "}")); err != nil || !got.Present() || calls != 1 {
			t.Fatalf("Go decoder did not handle an ineligible wire form: %v", err)
		}
	}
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
	wrong = record
	wrong.Revision++
	if got, err := reader.OpenAgentSignIn(wrong, &key, sealed); err == nil || got.Present() {
		t.Fatal("mismatched seal revision returned a credential")
	}
	for _, tc := range []struct {
		name, body, data string
		present, valid   bool
	}{
		{"legacy byte array", `{"data":[102,105,120],"rev":6,"modified":13}`, "fix", true, true},
		{"sign-out", `{"rev":6,"modified":13}`, "", false, true},
		{"wrong base64", `{"data":"%%%","rev":6,"modified":13}`, "", false, false},
		{"decoded bytes followed by invalid metadata", `{"data":"Zml4","rev":false,"modified":13}`, "", false, false},
	} {
		t.Run(tc.name, func(t *testing.T) {
			// Write the legacy JSON bytes verbatim, including accepted older data shapes.
			envelope, err := writer.Seal(record, &key, []byte(tc.body))
			if err != nil {
				t.Fatal(err)
			}
			got, err := reader.OpenAgentSignIn(record, &key, envelope)
			if (err == nil) != tc.valid || got.Present() != tc.present || !bytes.Equal(got.data, []byte(tc.data)) {
				t.Fatalf("sealed sign-in reader changed behavior: %v", err)
			}
		})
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
