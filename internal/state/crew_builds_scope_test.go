package state

import (
	"errors"
	"testing"
)

func TestCrewBuildScopeDefaultsToEveryEligibleCheckout(t *testing.T) {
	s, err := Open(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	defer s.Close()
	ctx := t.Context()
	local, err := s.NodeID(ctx)
	if err != nil {
		t.Fatal(err)
	}
	exec := func(query string, args ...any) {
		t.Helper()
		if _, err := s.DB.Exec(query, args...); err != nil {
			t.Fatal(err)
		}
	}
	checkout := func(id, node, project string, used int, extra string) {
		t.Helper()
		exec("INSERT INTO sessions(id,node_id,directory,project_key,transport,last_used,crew_link,account_private,started_by) VALUES (?,?,?,?,'acp',?,?,?,?)",
			id, node, "/src/"+id, project, used, extra, map[bool]int{true: 1}[extra == "private"], `{"incarnation":"other"}`)
	}
	exec("INSERT INTO mesh_nodes(node_id) VALUES ('peer')")
	checkout("a-local", local, "example.com/a", 1, "")
	checkout("a-peer", "peer", "example.com/a", 2, "")
	checkout("b-removed", "gone", "example.com/b", 3, "")                                         // not a mesh machine
	checkout("c-private", local, "example.com/c", 4, "private")                                   // another account's private chat
	checkout("d-crew", local, "dir:crew", 5, `{"turn_chat":true,"thread_id":"t","agent_id":"x"}`) // a Crew workspace
	agent := CrewAgent{Account: "owner", Builds: "ask"}
	grant := func(a CrewAgent, project, machine string) (string, error) {
		t.Helper()
		return crewBuildGrant(ctx, s.Reader, a.Account, a, CrewBuildBrief{ProjectKey: project, Machine: machine})
	}
	if m, err := grant(agent, "example.com/a", ""); err != nil || m != "peer" {
		t.Fatalf("newest checkout: %q, %v", m, err)
	}
	if m, err := grant(agent, "example.com/a", local); err != nil || m != local {
		t.Fatalf("chosen machine: %q, %v", m, err)
	}
	for _, project := range []string{"example.com/b", "example.com/c", "dir:crew", "example.com/new"} {
		if _, err := grant(agent, project, ""); !errors.Is(err, ErrCrewNoCheckout) {
			t.Fatalf("%s: %v", project, err)
		}
	}
	// A project opened later is eligible without any settings change.
	checkout("new", "peer", "example.com/new", 6, "")
	if m, err := grant(agent, "example.com/new", ""); err != nil || m != "peer" {
		t.Fatalf("new project: %q, %v", m, err)
	}
	excluded := agent
	excluded.ExcludeMachines = []string{"peer"}
	if m, err := grant(excluded, "example.com/a", ""); err != nil || m != local {
		t.Fatalf("machine exclusion: %q, %v", m, err)
	}
	if _, err := grant(excluded, "example.com/new", ""); !errors.Is(err, ErrCrewBuildScope) {
		t.Fatalf("only checkout excluded: %v", err)
	}
	excluded.ExcludeProjects = []string{"example.com/a"}
	if _, err := grant(excluded, "example.com/a", local); !errors.Is(err, ErrCrewBuildScope) {
		t.Fatalf("project exclusion: %v", err)
	}
	legacy := agent
	legacy.Projects = []CrewProject{{ProjectKey: "example.com/a", Machines: []string{local}}}
	if m, err := grant(legacy, "example.com/a", ""); err != nil || m != local {
		t.Fatalf("legacy allowlist: %q, %v", m, err)
	}
	if _, err := grant(legacy, "example.com/new", ""); !errors.Is(err, ErrCrewBuildScope) {
		t.Fatalf("legacy allowlist outside: %v", err)
	}
	never := agent
	never.Builds = "never"
	if _, err := grant(never, "example.com/a", ""); !errors.Is(err, ErrCrewBuildsOff) {
		t.Fatalf("never: %v", err)
	}
	scope, err := s.CrewBuildScope(ctx, excluded)
	if err != nil || len(scope) != 0 {
		t.Fatalf("scope with exclusions = %+v, %v", scope, err)
	}
	if scope, err = s.CrewBuildScope(ctx, agent); err != nil || len(scope) != 2 || scope[0].ProjectKey != "example.com/new" || len(scope[1].Machines) != 2 {
		t.Fatalf("scope = %+v, %v", scope, err)
	}
}
