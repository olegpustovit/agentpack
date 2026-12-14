package native

import (
	"bytes"
	"encoding/json"
	"errors"
	"reflect"
	"strings"
	"testing"
)

func TestGoGitIdentityDelivery(t *testing.T) {
	checkGitIdentityDelivery(t, SecretCodec{}, SecretCodec{})
}

func checkGitIdentityDelivery(t *testing.T, writer, reader SecretCodec) {
	t.Helper()
	key := [32]byte{51, 72}
	record := SecretRecord{Table: "git_identities", Account: "owner@example.test", Row: "fixture", Revision: 7}
	body := []byte(`{"gh_token":"fake-github-token","gh_login":"fixture-user","gh_ssh_aliases":["ghe-fixture"],"generation":3}`)
	sealed, err := writer.Seal(record, &key, body)
	if err != nil {
		t.Fatal(err)
	}
	if got, err := reader.OpenGitIdentityDelivery(record, &key, sealed, 4); err == nil || !reflect.DeepEqual(got, GitIdentityDelivery{}) {
		t.Fatal("returned Git identity delivery for the wrong credential generation")
	}
	for _, wrong := range []SecretRecord{
		{Table: record.Table, Account: "other@example.test", Row: record.Row, Revision: record.Revision},
		{Table: record.Table, Account: record.Account, Row: "other-row", Revision: record.Revision},
		{Table: record.Table, Account: record.Account, Row: record.Row, Revision: record.Revision + 1},
	} {
		if _, err := reader.OpenGitIdentityDelivery(wrong, &key, sealed, 3); err == nil {
			t.Fatal("accepted ciphertext from a different record")
		}
	}
	delivery, err := reader.OpenGitIdentityDelivery(record, &key, sealed, 3)
	if err != nil || delivery.Login != "fixture-user" || len(delivery.Aliases) != 1 || delivery.Aliases[0] != "ghe-fixture" {
		t.Fatal("GitHub identity metadata was lost", err)
	}
	env, err := delivery.PrepareEnvironment(t.TempDir(), record.Row, "Work", "work@example.test", nil)
	if err != nil {
		t.Fatal(err)
	}
	base := map[string]string{"gh_token": "wrong", "APP_TOKEN": "fake-app-token"}
	if got := env.Merge(base); got["GH_TOKEN"] != "fake-github-token" || got["gh_token"] != "" || got["APP_TOKEN"] != "fake-app-token" || len(base) != 2 {
		t.Fatal("Git delivery did not override the local GitHub environment")
	}
}

func TestGitIdentitySecretWire(t *testing.T) {
	checkGitIdentitySecretWire(t, SecretCodec{}, SecretCodec{})
}

func checkGitIdentitySecretWire(t *testing.T, writer, reader SecretCodec) {
	t.Helper()
	const legacy = `{"ssh_private":"fake-key","ssh_public":"fake-public","gh_token":"fake-github-token","gh_login":"fixture-user","gh_verified_emails":["test@example.test"],"gh_noreply":"noreply@example.test","gh_scopes":["repo"],"gh_ssh_aliases":["github-fixture"],"key_on_github":true,"generation":3}`
	secret, err := DecodeLegacyGitIdentitySecret([]byte(legacy))
	if err != nil || secret.GHToken != NewGitHubToken("fake-github-token") || secret.SSHPrivate != NewSSHPrivateKey("fake-key") || secret.Generation != 3 {
		t.Fatal("could not read the legacy Git identity", err)
	}
	metadata, err := json.Marshal(secret)
	if err != nil || bytes.Contains(metadata, []byte("fake-github-token")) || bytes.Contains(metadata, []byte("fake-key")) {
		t.Fatal("generic serialization exposed Git credentials", err)
	}
	cell, err := secret.EncodeLegacyCell()
	if err != nil || !bytes.Equal(cell, []byte(legacy)) {
		t.Fatal("legacy Git identity bytes changed", err)
	}
	key := [32]byte{63, 52}
	record := SecretRecord{Table: "git_identities", Account: "owner@example.test", Row: "fixture", Revision: 7}
	sealed, err := writer.SealGitIdentitySecret(record, &key, secret)
	if err != nil {
		t.Fatal(err)
	}
	oldPayload, err := reader.Open(record, &key, sealed)
	if err != nil || string(oldPayload) != legacy {
		t.Fatal("older reader received different credential bytes", err)
	}
	if got, err := reader.OpenGitIdentitySecret(record, &key, sealed, 4); err == nil || !reflect.DeepEqual(got, GitIdentitySecret{}) {
		t.Fatal("returned Git identity secret for the wrong credential generation")
	}
	malformed, err := writer.Seal(record, &key, []byte(`{"gh_token":"fake-token","generation":"invalid"}`))
	if err != nil {
		t.Fatal(err)
	}
	if got, err := reader.OpenGitIdentitySecret(record, &key, malformed, 3); err == nil || !reflect.DeepEqual(got, GitIdentitySecret{}) {
		t.Fatal("returned Git identity secret from an invalid payload")
	}
	if got, err := reader.OpenGitIdentityDelivery(record, &key, malformed, 3); err == nil || !reflect.DeepEqual(got, GitIdentityDelivery{}) {
		t.Fatal("returned Git identity delivery from an invalid payload")
	}
	oldCiphertext, err := writer.Seal(record, &key, []byte(legacy))
	if err != nil {
		t.Fatal(err)
	}
	got, err := reader.OpenGitIdentitySecret(record, &key, oldCiphertext, 3)
	if err != nil || !reflect.DeepEqual(got, secret) {
		t.Fatal("older sealed credential could not be opened", err)
	}
}

func TestGoSealedGitDeliveryProjection(t *testing.T) {
	checkGitDeliveryProjection(t, SecretCodec{})
}

func checkGitDeliveryProjection(t *testing.T, codec SecretCodec) {
	t.Helper()
	goCodec := SecretCodec{}
	key := [32]byte{51, 72}
	record := SecretRecord{Table: "git_identities", Account: "owner@example.test", Row: "fixture", Revision: 7}
	material := GitIdentitySecret{
		SSHPrivate: NewSSHPrivateKey("synthetic key\nwith tab\tquote\" and backslash\\"),
		SSHPublic:  "fixture public key <&>", GHToken: NewGitHubToken("token\x00fixture"), GHLogin: "fixture-é🔑",
		GHVerifiedEmails: []string{"test@example.test"}, GHNoreply: "noreply@example.test",
		GHScopes: []string{"repo"}, GHSSHAliases: []string{"", "repo\u2028fixture"},
		KeyOnGitHub: true, Generation: 7,
	}
	sealed, err := goCodec.SealGitIdentitySecret(record, &key, material)
	if err != nil {
		t.Fatal(err)
	}
	direct := codec
	if direct.gitDelivery != nil {
		direct.callRecord = func(uint32, []byte, []byte, []byte, []byte, func([]byte) error) error {
			t.Error("native projection unexpectedly opened a full record")
			return errors.New("unexpected fallback")
		}
	}
	want, err := goCodec.OpenGitIdentityDelivery(record, &key, sealed, 7)
	if err != nil {
		t.Fatal(err)
	}
	got, err := direct.OpenGitIdentityDelivery(record, &key, sealed, 7)
	if err != nil || !reflect.DeepEqual(got, want) {
		t.Fatal("sealed Git projection changed delivery fields", err)
	}
	wrong := record
	wrong.Account = "other@example.test"
	for _, fixture := range []struct {
		record     SecretRecord
		generation int64
	}{
		{record, 8}, {wrong, 7},
	} {
		if got, err := direct.OpenGitIdentityDelivery(fixture.record, &key, sealed, fixture.generation); err == nil || !reflect.DeepEqual(got, GitIdentityDelivery{}) {
			t.Fatal("returned Git material without authenticating its account and generation")
		}
	}
	sealed[len(sealed)-1] ^= 1
	if got, err := direct.OpenGitIdentityDelivery(record, &key, sealed, 7); err == nil || !reflect.DeepEqual(got, GitIdentityDelivery{}) {
		t.Fatal("returned Git material for modified ciphertext")
	}
	for _, body := range []string{
		` {"generation":7, "GH_TOKEN":"first", "gh_token":null,"gh_ssh_aliases":[]} `,
		`{"gh_token":"fake-\ud83d\udd11","generation":7}`,
		`{"gh_token":"fake-\ud800","generation":7}`,
		`{"gh_token":"fake-token","other":{"x":true},"generation":7}`,
		`{"gh_token":"fake-token","generation":07}`,
		`{"gh_token":"fake-token","gh_ssh_aliases":["fixture",],"generation":7}`,
		`{"gh_token":"fake-token","generation":"invalid"}`,
		`{"generation":7,"gh_token":"fake-token"}` + strings.Repeat(" ", 64*1024),
	} {
		sealed, err := goCodec.Seal(record, &key, []byte(body))
		if err != nil {
			t.Fatal(err)
		}
		want, wantErr := goCodec.OpenGitIdentityDelivery(record, &key, sealed, 7)
		got, gotErr := codec.OpenGitIdentityDelivery(record, &key, sealed, 7)
		if (gotErr == nil) != (wantErr == nil) || !reflect.DeepEqual(got, want) {
			t.Fatal("sealed Git compatibility read differed from Go")
		}
	}
}
