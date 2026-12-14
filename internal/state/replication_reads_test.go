package state

import (
	"bytes"
	"database/sql"
	"errors"
	"reflect"
	"testing"
)

func TestNativeReplicationReadsMatchGo(t *testing.T) {
	lib := stateDBLibrary()
	if lib == nil || !lib.typedReads {
		t.Skip("native typed reads unavailable")
	}
	home := t.TempDir()
	native, err := Open(home)
	if err != nil {
		t.Fatal(err)
	}
	defer native.Close()
	ctx := t.Context()
	// The Go SQL here is deliberately invalid to prove the native ID selects the statement.
	var site []byte
	if err := native.Reader.QueryRowContext(withDBOp(ctx, dbReadSite), "invalid fallback SQL").Scan(&site); err != nil {
		t.Fatal(err)
	}
	if _, err := native.DB.Exec("INSERT INTO sessions(id,name) VALUES ('s','session')"); err != nil {
		t.Fatal(err)
	}
	if err := Transaction(ctx, native.DB, func(tx *sql.Tx) error {
		_, err := tx.Exec("INSERT INTO conversation_events(session_id,seq,body) VALUES ('s',1,?),('s',2,?)", "first <&> line", "second\nline")
		return err
	}); err != nil {
		t.Fatal(err)
	}

	type result struct {
		data   string
		cursor int64
		err    string
	}
	type snapshot struct {
		site                                    []byte
		version                                 int64
		positions                               []OriginPosition
		position                                int64
		firstBatch, secondBatch, ingestionBatch string
		pages                                   []result
	}
	read := func(store *Store) snapshot {
		t.Helper()
		r := store.Replicator()
		var state snapshot
		var err error
		state.site, err = store.SiteID(ctx)
		if err != nil {
			t.Fatal(err)
		}
		state.version, err = store.DBVersion(ctx)
		if err != nil {
			t.Fatal(err)
		}
		state.positions, err = r.Positions(ctx)
		if err != nil {
			t.Fatal(err)
		}
		state.position, err = r.Position(ctx, site)
		if err != nil {
			t.Fatal(err)
		}
		var first, second, ingestion bytes.Buffer
		if err := r.WriteLogBatch(ctx, site, 1, &first); err != nil {
			t.Fatal(err)
		}
		if err := r.WriteLogBatch(ctx, site, 2, &second); err != nil {
			t.Fatal(err)
		}
		if err := r.WriteVersion(ctx, state.version, nil, &ingestion); err != nil {
			t.Fatal(err)
		}
		state.firstBatch, state.secondBatch, state.ingestionBatch = first.String(), second.String(), ingestion.String()
		for _, tc := range []struct {
			after int64
			limit int
		}{{0, first.Len()}, {0, 1 << 20}, {1, 2}, {state.position + 1, 1 << 20}} {
			page, next, err := r.LogPage(ctx, site, tc.after, tc.limit)
			res := result{string(page), next, ""}
			if err != nil {
				res.err = err.Error()
			}
			state.pages = append(state.pages, res)
		}
		page, next, err := r.ChangePage(ctx, 0, site, 2)
		if err != nil {
			t.Fatal(err)
		}
		state.pages = append(state.pages, result{string(page), next, ""})
		return state
	}
	want := read(native)
	if want.position != 2 || want.pages[0] != (result{want.firstBatch, 1, ""}) || want.pages[4] != (result{"[]", want.version, ""}) {
		t.Fatalf("unexpected page bounds or exclusion: position=%d pages=%#v", want.position, want.pages)
	}
	if _, _, err := native.Replicator().LogPage(ctx, site, 1, 2); !errors.Is(err, ErrChangeVersionTooLarge) {
		t.Fatalf("oversized batch: %v", err)
	}
	if err := native.Close(); err != nil {
		t.Fatal(err)
	}
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	rollback, err := Open(home)
	if err != nil {
		t.Fatal(err)
	}
	defer rollback.Close()
	if got := read(rollback); !reflect.DeepEqual(got, want) {
		t.Fatalf("Go and native snapshots differ\nGo: %#v\nNative: %#v", got, want)
	}
}
