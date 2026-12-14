package native

import (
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
	if _, err := reader.OpenGitIdentityDelivery(record, &key, sealed, 4); err == nil {
		t.Fatal("accepted the wrong credential generation")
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
