package gateway

import (
	"testing"

	"github.com/olegpustovit/agentpack/internal/native"
	"github.com/olegpustovit/agentpack/internal/state"
)

func TestCrewWakeUsesProjectGitIdentity(t *testing.T) {
	g, _ := identityGateway(t, t.TempDir(), nil)
	ctx := t.Context()
	store := g.store
	const email = "ci@example.test"
	const account = "ci-account"
	const repo = "github.com/acme/project"
	_, err := store.DB.ExecContext(ctx, "INSERT INTO users(email,incarnation) VALUES (?,?)", email, account)
	if err != nil {
		t.Fatal(err)
	}
	creds := store.Credentials()
	for _, id := range []string{"default", "repo", "folder"} {
		err := creds.InsertGitIdentity(ctx, state.GitIdentity{ID: id, Account: email, Name: "Author", Email: email, Secret: native.GitIdentitySecret{GHToken: native.NewGitHubToken(id + "-token")}})
		if err != nil {
			t.Fatal(err)
		}
	}
	if err := creds.SetGitIdentityDefault(ctx, email, "default"); err != nil {
		t.Fatal(err)
	}
	dir := t.TempDir()
	node, err := store.NodeID(ctx)
	if err != nil {
		t.Fatal(err)
	}
	spec := state.CrewWakeSchedule{ProjectKey: repo}
	if _, err := g.crewWakeGitHubToken(ctx, account, spec); err == nil {
		t.Fatal("used a token without an account-owned project")
	}
	_, err = store.DB.ExecContext(ctx, `INSERT INTO sessions(id,directory,node_id,owner_email,started_by,project_key)
 VALUES ('build',?,?,?,json_object('incarnation',?),?)`, dir, node, email, account, repo)
	if err != nil {
		t.Fatal(err)
	}
	assertToken := func(want string) {
		t.Helper()
		token, err := g.crewWakeGitHubToken(ctx, account, spec)
		if err != nil || token.Digest() != native.NewGitHubToken(want+"-token").Digest() {
			t.Fatalf("did not select %s identity: %v", want, err)
		}
	}
	bind := func(b state.GitIdentityBinding) {
		t.Helper()
		if err := creds.SetGitIdentityBinding(ctx, email, b, nil); err != nil {
			t.Fatal(err)
		}
	}
	assertToken("default")
	bind(state.GitIdentityBinding{Scope: "repo", Target: "github.com/Acme/Project", IdentityID: "repo"})
	assertToken("repo")
	bind(state.GitIdentityBinding{Scope: "folder", Target: dir, NodeID: node, IdentityID: "folder"})
	assertToken("folder")
	bind(state.GitIdentityBinding{Scope: "folder", Target: dir, NodeID: node})
	if _, err := g.crewWakeGitHubToken(ctx, account, spec); err == nil {
		t.Fatal("machine binding fell back to an account token")
	}
}
