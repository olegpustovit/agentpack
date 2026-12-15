package state

import (
	"reflect"
	"testing"

	"github.com/olegpustovit/agentpack/internal/native"
)

func TestGitIdentityReplicationKeepsNewerGeneration(t *testing.T) {
	stores := originStores(t, "a", "b")
	a, b := stores[0], stores[1]
	ctx := t.Context()
	as, err := a.SiteID(ctx)
	if err != nil {
		t.Fatal(err)
	}
	bs, err := b.SiteID(ctx)
	if err != nil {
		t.Fatal(err)
	}
	identity := GitIdentity{
		ID: "giti-test", Account: "owner@example.com", Label: "Work", Name: "Example", Email: "work@example.com", CreatedNode: "a", CreatedAt: 12,
		Secret: native.GitIdentitySecret{Generation: 1, SSHPrivate: native.NewSSHPrivateKey("fixture-private"), SSHPublic: "fixture-public", GHToken: native.NewGitHubToken("fixture-token"), GHLogin: "work-user", GHSSHAliases: []string{"github-cx2"}, GHScopes: []string{"repo"}, GHVerifiedEmails: []string{"work@example.com"}},
	}
	binding := GitIdentityBinding{Scope: "folder", Target: "/work", NodeID: "a", IdentityID: ""}
	check := func(err error) {
		t.Helper()
		if err != nil {
			t.Fatal(err)
		}
	}
	ac, bc := a.Credentials(), b.Credentials()
	check(ac.InsertGitIdentity(ctx, identity))
	check(ac.SetGitIdentityDefault(ctx, identity.Account, identity.ID))
	check(ac.SetGitIdentityBinding(ctx, identity.Account, binding, nil))
	executeSQL(t, a, "INSERT INTO sessions(id,node_id,git_identity) VALUES ('override','a','giti-test'),('machine','a',''),('inherit','a',NULL)")
	if rejected := pullLog(t, a, b, as); len(rejected) != 0 {
		t.Fatal("git identity replication was rejected")
	}
	got, err := bc.GitIdentity(ctx, identity.Account, identity.ID)
	check(err)
	if !reflect.DeepEqual(got, identity) {
		t.Fatal("git identity changed during replication")
	}
	defaultID, err := bc.GitIdentityDefault(ctx, identity.Account)
	check(err)
	bindings, err := bc.GitIdentityBindings(ctx, identity.Account)
	check(err)
	if defaultID != identity.ID || len(bindings) != 1 || bindings[0] != binding {
		t.Fatal(defaultID, bindings)
	}
	for id, want := range map[string]*string{"override": &identity.ID, "machine": new(string), "inherit": nil} {
		var got *string
		check(b.Reader.QueryRowContext(ctx, "SELECT git_identity FROM sessions WHERE id=?", id).Scan(&got))
		if !reflect.DeepEqual(got, want) {
			t.Fatalf("session override %s did not replicate", id)
		}
	}
	// The lower generation is written last. Wall-clock order must still lose to generation.
	for _, token := range []string{"intermediate", "newer"} {
		check(ac.UpdateGitIdentitySecret(ctx, identity.Account, identity.ID, func(secret *native.GitIdentitySecret) error {
			secret.GHToken = native.NewGitHubToken(token)
			return nil
		}))
	}
	check(bc.UpdateGitIdentitySecret(ctx, identity.Account, identity.ID, func(secret *native.GitIdentitySecret) error {
		secret.GHToken = native.NewGitHubToken("written-later")
		return nil
	}))
	pullLog(t, b, a, bs)
	pullLog(t, a, b, as)
	for _, creds := range []Credentials{ac, bc} {
		got, err := creds.GitIdentity(ctx, identity.Account, identity.ID)
		check(err)
		if got.Secret.Generation != 3 || got.Secret.GHToken != native.NewGitHubToken("newer") || got.Secret.SSHPrivate != identity.Secret.SSHPrivate {
			t.Fatal("the latest secret generation did not win")
		}
	}
	check(bc.UpdateGitIdentitySecret(ctx, identity.Account, identity.ID, func(secret *native.GitIdentitySecret) error {
		secret.GHToken, secret.GHScopes = native.GitHubToken{}, nil
		return nil
	}))
	pullLog(t, b, a, bs)
	got, err = ac.GitIdentity(ctx, identity.Account, identity.ID)
	check(err)
	if got.Secret.GHToken.Present() || len(got.Secret.GHScopes) != 0 || !reflect.DeepEqual(got.Secret.GHSSHAliases, identity.Secret.GHSSHAliases) {
		t.Fatal("disconnect did not replicate separately from alias settings")
	}

}
