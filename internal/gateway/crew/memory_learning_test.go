package crew

import (
	"encoding/json"
	"errors"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/olegpustovit/agentpack/internal/state"
)

func TestAgentRememberIsActiveAndForgettable(t *testing.T) {
	m, a, thread := memoryFixture(t)
	b := startMemoryTurn(t, m, thread.ID, a.ID, "owner", "message", `{"text":"Check results"}`)
	id, status := rememberMemory(t, m, b, "Owner likes short answers", "agent", "")
	if status != "active" {
		t.Fatalf("agent note: %s", status)
	}
	_, status = rememberMemory(t, m, b, "Everyone likes short answers", "thread", "")
	if status != "proposed" {
		t.Fatalf("thread note: %s", status)
	}
	memoryRequest(t, m, memoryOwner, "PATCH", "/"+id, `{"op":"forget"}`, 200)
}

func TestRecallSearchesOnlyMemberThreadHistory(t *testing.T) {
	m, a, direct := memoryFixture(t)
	ctx := t.Context()
	other, err := m.Store.SaveCrewAgent(ctx, memoryOwner, state.CrewAgent{Name: "Other", BudgetReplies: 10})
	requireMemoryResult(t, other, err)
	elsewhere, err := m.Store.SaveCrewThread(ctx, memoryOwner, state.CrewThread{Title: "Elsewhere"}, []string{other.ID})
	requireMemoryResult(t, elsewhere, err)
	for thread, text := range map[string]string{direct.ID: "Umbrellas live by the pantry door", elsewhere.ID: "Umbrellas are in the other room"} {
		item, err := m.Store.AppendItem(ctx, memoryOwner, state.CrewItem{ThreadID: thread, AuthorKind: "owner", Kind: "message", Body: json.RawMessage(`{"text":"` + text + `"}`), OpID: "history:" + thread})
		requireMemoryResult(t, item, err)
	}
	b := startMemoryTurn(t, m, direct.ID, a.ID, "owner", "message", `{"text":"Where are the umbrellas?"}`)
	var out struct {
		History []state.CrewHistoryHit `json:"history"`
	}
	if err := json.Unmarshal(callMemoryTool(t, m, b, "recall", `{"query":"umbrellas"}`), &out); err != nil {
		t.Fatal(err)
	}
	if len(out.History) != 1 || out.History[0].ThreadID != direct.ID || out.History[0].Seq != 1 || !strings.Contains(out.History[0].Excerpt, "pantry") {
		t.Fatalf("history: %+v", out.History)
	}
}

func TestSaveSkill(t *testing.T) {
	m, a, thread := memoryFixture(t)
	m.Home = t.TempDir()
	b := startMemoryTurn(t, m, thread.ID, a.ID, "owner", "message", `{"text":"Learn this"}`)
	call := func(name, body string) error {
		raw, _ := json.Marshal(map[string]string{"name": name, "description": "Ship it: carefully", "body": body})
		_, err := m.Call(t.Context(), b, "save_skill", raw)
		return err
	}
	file := filepath.Join(Workspace(m.Home, a.ID), ".agents", "skills", "ship-it", "SKILL.md")
	if err := call("ship-it", "Step one"); err != nil {
		t.Fatal(err)
	}
	got, err := os.ReadFile(file)
	requireMemoryResult(t, got, err)
	if string(got) != "---\nname: ship-it\ndescription: \"Ship it: carefully\"\n---\n\nStep one\n" {
		t.Fatalf("skill file: %q", got)
	}
	if err := call("ship-it", "Step two"); err != nil {
		t.Fatal(err)
	}
	bak, err := os.ReadFile(file + ".bak")
	requireMemoryResult(t, bak, err)
	if !strings.Contains(string(bak), "Step one") {
		t.Fatalf("backup: %q", bak)
	}
	for _, name := range []string{"Ship", "a", "../x", "-x"} {
		if err := call(name, "body"); !errors.Is(err, state.ErrCrewInvalid) {
			t.Fatalf("%q: %v", name, err)
		}
	}
	if err := call("big", strings.Repeat("x", skillBodyLimit+1)); !errors.Is(err, state.ErrCrewInvalid) {
		t.Fatalf("oversized: %v", err)
	}
	if err := call("leak", "token ghp_"+"aB3dE5fG7hJ9kL2mN4pQ6rS8tU1vW3xY5zA7"); !errors.Is(err, errMemorySecret) {
		t.Fatalf("secret: %v", err)
	}
	if _, err := os.Stat(filepath.Join(filepath.Dir(filepath.Dir(file)), "leak")); !os.IsNotExist(err) {
		t.Fatalf("secret skill written: %v", err)
	}
	rows, _, err := m.Store.CrewItems(t.Context(), memoryOwner, thread.ID, 0, 200)
	requireMemoryResult(t, rows, err)
	if last := rows[len(rows)-1]; last.Kind != "memory" || !strings.Contains(string(last.Body), `"action":"skill_saved","name":"ship-it"`) {
		t.Fatalf("item: %+v", last)
	}
}
