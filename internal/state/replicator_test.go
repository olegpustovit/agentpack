package state

import (
	"encoding/json"
	"testing"
)

func TestReplicatorHooksQuarantineAndSignalChangedTables(t *testing.T) {
	RegisterValidation("agent_defaults", func(_ *Store, change Change) (string, error) {
		var text string
		if change.Column == "value" && json.Unmarshal(change.Value.Data, &text) == nil && text == "bad" {
			return "refused by hook", nil
		}
		return "", nil
	})
	ctx := t.Context()
	a, err := Open(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	defer a.Close()
	b, err := Open(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	defer b.Close()
	if _, err := a.DB.Exec("INSERT INTO agent_defaults(key,value) VALUES ('good','good'),('bad','bad')"); err != nil {
		t.Fatal(err)
	}
	changes, next, err := a.Replicator().Changes(ctx, 0, nil, 1<<20)
	if err != nil {
		t.Fatal(err)
	}
	site, _ := a.SiteID(ctx)
	rejected, err := b.Replicator().ApplyPage(ctx, changes, site, next)
	if err != nil || len(rejected) != 1 || rejected[0].Reason != "refused by hook" {
		t.Fatalf("rejected %v %v", rejected, err)
	}
	var good string
	if err := b.Reader.QueryRow("SELECT value FROM agent_defaults WHERE key='good'").Scan(&good); err != nil || good != "good" {
		t.Fatal(good, err)
	}
	select {
	case <-b.Replicator().Changed():
	default:
		t.Fatal("no change signal")
	}
	if tables := b.Replicator().TakeChanged(); !tables["agent_defaults"] || len(tables) != 1 {
		t.Fatal(tables)
	}
	if tables := b.Replicator().TakeChanged(); len(tables) != 0 {
		t.Fatal("tables were not drained", tables)
	}
}
