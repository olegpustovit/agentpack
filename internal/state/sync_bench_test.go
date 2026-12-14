package state

import (
	"bytes"
	"database/sql"
	"encoding/json"
	"fmt"
	"strings"
	"testing"
)

// BenchmarkChangesFirstSync pages a fresh peer through every event; the cost per event must stay flat as history grows.
func BenchmarkChangesFirstSync(b *testing.B) {
	for _, events := range []int{20_000, 200_000} {
		b.Run(fmt.Sprint(events), func(b *testing.B) {
			s, err := Open(b.TempDir())
			if err != nil {
				b.Fatal(err)
			}
			defer s.Close()
			tx, err := s.DB.Begin()
			if err != nil {
				b.Fatal(err)
			}
			body := strings.Repeat("x", 200)
			for i := range events {
				// One version per 100 events, like a sink batch.
				if i%100 == 0 && i > 0 {
					if err := tx.Commit(); err != nil {
						b.Fatal(err)
					}
					if tx, err = s.DB.Begin(); err != nil {
						b.Fatal(err)
					}
				}
				if _, err := tx.Exec("INSERT INTO conversation_events(session_id,seq,body) VALUES ('s',?,?)", i, body); err != nil {
					b.Fatal(err)
				}
			}
			if err := tx.Commit(); err != nil {
				b.Fatal(err)
			}
			b.ResetTimer()
			for range b.N {
				since, pages := int64(0), 0
				for {
					_, next, err := s.Replicator().Changes(b.Context(), since, nil, 4<<20)
					if err != nil {
						b.Fatal(err)
					}
					if next == since {
						break
					}
					since = next
					pages++
				}
				b.ReportMetric(float64(b.Elapsed().Nanoseconds())/float64(b.N*events), "ns/event")
			}
		})
	}
}

func BenchmarkInsertEvents(b *testing.B) {
	const count = 10_000
	for range b.N {
		b.StopTimer()
		s, err := Open(b.TempDir())
		if err != nil {
			b.Fatal(err)
		}
		if _, err := s.DB.Exec("INSERT INTO sessions(id,node_id) VALUES ('s'," + LocalNodeSQL + ")"); err != nil {
			b.Fatal(err)
		}
		body := strings.Repeat("x", 200)
		b.StartTimer()
		err = Transaction(b.Context(), s.DB, func(tx *sql.Tx) error {
			insert, err := tx.Prepare("INSERT INTO conversation_events(session_id,seq,body) VALUES ('s',?,?)")
			if err != nil {
				return err
			}
			defer insert.Close()
			for i := 1; i <= count; i++ {
				if _, err := insert.Exec(i, body); err != nil {
					return err
				}
			}
			return nil
		})
		b.StopTimer()
		if err != nil {
			b.Fatal(err)
		}
		if err := s.Close(); err != nil {
			b.Fatal(err)
		}
	}
	b.ReportMetric(count, "events/op")
}

func BenchmarkReplicatedFieldPage(b *testing.B) {
	const rows = 1200
	source, err := Open(b.TempDir())
	if err != nil {
		b.Fatal(err)
	}
	defer source.Close()
	ctx := b.Context()
	if err := Transaction(ctx, source.DB, func(tx *sql.Tx) error {
		for i := range rows {
			if _, err := tx.ExecContext(ctx, "INSERT INTO mesh_settings VALUES (?,?)", fmt.Sprint(i), "setting"); err != nil {
				return err
			}
		}
		return nil
	}); err != nil {
		b.Fatal(err)
	}
	site, err := source.SiteID(ctx)
	if err != nil {
		b.Fatal(err)
	}
	wire, cursor, err := source.Replicator().LogPage(ctx, site, 0, 4<<20)
	if err != nil {
		b.Fatal(err)
	}
	var page []Change
	if err := json.Unmarshal(wire, &page); err != nil || len(page) == 0 {
		b.Fatalf("page length %d: %v", len(page), err)
	}
	benchmarkReplicatedPage(b, site, cursor, page, nil)
}

func BenchmarkReplicatedHistoricalPage(b *testing.B) {
	const events = 1200
	ctx := b.Context()
	source, err := Open(b.TempDir())
	if err != nil {
		b.Fatal(err)
	}
	defer source.Close()
	if err := source.BindNode(ctx, "old"); err != nil {
		b.Fatal(err)
	}
	if _, err := source.DB.ExecContext(ctx, "INSERT INTO sessions(id,node_id) VALUES ('chat','old')"); err != nil {
		b.Fatal(err)
	}
	if err := Transaction(ctx, source.DB, func(tx *sql.Tx) error {
		for i := 1; i <= events; i++ {
			if _, err := tx.ExecContext(ctx, "INSERT INTO conversation_events(session_id,seq,body) VALUES ('chat',?,'event')", i); err != nil {
				return err
			}
		}
		return nil
	}); err != nil {
		b.Fatal(err)
	}
	if _, err := source.DB.ExecContext(ctx, "UPDATE sessions SET node_id='new' WHERE id='chat'"); err != nil {
		b.Fatal(err)
	}
	site, err := source.SiteID(ctx)
	if err != nil {
		b.Fatal(err)
	}
	var pages [3][]Change
	for i := range pages {
		var wire bytes.Buffer
		if err := source.Replicator().WriteLogBatch(ctx, site, int64(i+1), &wire); err != nil {
			b.Fatal(err)
		}
		if err := json.Unmarshal(wire.Bytes(), &pages[i]); err != nil || len(pages[i]) == 0 {
			b.Fatalf("page %d length %d: %v", i+1, len(pages[i]), err)
		}
	}
	if len(pages[1]) != events {
		b.Fatalf("historical page has %d events, want %d", len(pages[1]), events)
	}
	benchmarkReplicatedPage(b, site, 2, pages[1], func(receiver *Store) {
		for _, i := range []int{0, 2} {
			if rejected, err := receiver.Replicator().ApplyLog(ctx, pages[i], site, int64(i+1)); err != nil || len(rejected) != 0 {
				b.Fatalf("prepare receiver: %v %v", rejected, err)
			}
		}
	})
}

func benchmarkReplicatedPage(b *testing.B, site []byte, cursor int64, page []Change, setup func(*Store)) {
	b.Helper()
	ctx := b.Context()
	for b.Loop() {
		b.StopTimer()
		receiver, err := Open(b.TempDir())
		if err != nil {
			b.Fatal(err)
		}
		if setup != nil {
			setup(receiver)
		}
		b.StartTimer()
		rejected, err := receiver.Replicator().ApplyLog(ctx, page, site, cursor)
		b.StopTimer()
		if closeErr := receiver.Close(); closeErr != nil {
			b.Fatal(closeErr)
		}
		if err != nil || len(rejected) != 0 {
			b.Fatalf("apply: %v %v", rejected, err)
		}
		b.StartTimer()
	}
	b.ReportMetric(float64(len(page)), "changes/page")
}
