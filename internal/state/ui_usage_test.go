package state

import (
	"testing"
	"time"
)

func TestUIUsagePruneKeeps180Days(t *testing.T) {
	store, err := Open(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	defer store.Close()
	now := time.Date(2026, 3, 1, 12, 0, 0, 0, time.UTC)
	keep := now.AddDate(0, 0, -10).Format(time.DateOnly)
	drop := now.AddDate(0, 0, -200).Format(time.DateOnly)
	if err := store.RecordUIUsage(t.Context(), keep, []UIUsageRow{{Day: keep, ID: "toolbar.commands", Route: "/", Device: "desktop", N: 1}}); err != nil {
		t.Fatal(err)
	}
	if err := store.RecordUIUsage(t.Context(), drop, []UIUsageRow{{Day: drop, ID: "toolbar.commands", Route: "/", Device: "desktop", N: 1}}); err != nil {
		t.Fatal(err)
	}
	n, err := store.PruneUIUsage(t.Context(), now, 180)
	if err != nil || n != 1 {
		t.Fatalf("prune %d %v", n, err)
	}
	rows, _, err := store.ListUIUsage(t.Context(), "1970-01-01")
	if err != nil || len(rows) != 1 || rows[0].ID != "toolbar.commands" || rows[0].Uses != 1 {
		t.Fatalf("kept %+v %v", rows, err)
	}
}
