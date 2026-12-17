package state

import (
	"bytes"
	"slices"
	"strconv"
	"testing"
	"time"
)

// BenchmarkEmptyOriginWAL measures durable ApplyLog commits on a fresh database
// per run. Set TMPDIR to a directory on the volume under test.
func BenchmarkEmptyOriginWAL(b *testing.B) {
	for _, mode := range []struct{ name, driver, apply string }{
		{"Go", "go", "go"},
		{"GoApply", "", "go"},
		{"Rust", "", ""},
	} {
		b.Run(mode.name, func(b *testing.B) {
			b.Setenv("AGENTPACK_IMPL_DB", mode.driver)
			b.Setenv("AGENTPACK_IMPL_DB_APPLY", mode.apply)
			b.Setenv("AGENTPACK_IMPL_DB_CAPTURE", mode.apply)
			if mode.driver == "" {
				if lib := stateDBLibrary(); lib == nil || !lib.nativeReplication("") {
					b.Fatal("set AGENTPACK_LIB_DB to a DB ABI 1.18 or later dylib")
				}
			}
			store, err := Open(b.TempDir())
			if err != nil {
				b.Fatal(err)
			}
			b.Cleanup(func() {
				if err := store.Close(); err != nil {
					b.Error(err)
				}
			})
			for pragma, want := range map[string]string{
				"journal_mode": "wal", "synchronous": "2", "wal_autocheckpoint": "1000",
			} {
				var got string
				if err := store.DB.QueryRow("PRAGMA " + pragma).Scan(&got); err != nil || got != want {
					b.Fatalf("%s = %q, want %q (%v)", pragma, got, want, err)
				}
			}
			ctx := b.Context()
			r := store.Replicator()
			local, err := store.SiteID(ctx)
			if err != nil {
				b.Fatal(err)
			}
			origin := bytes.Clone(local)
			origin[0] ^= 1
			var seq int64
			commit := func() {
				seq++
				if rejected, err := r.ApplyLog(ctx, nil, origin, seq); err != nil || len(rejected) != 0 {
					b.Fatalf("commit %d: rejected=%v err=%v", seq, rejected, err)
				}
			}
			for range 48 {
				commit()
			}
			samples := make([]time.Duration, 0, 512)
			for b.Loop() {
				start := time.Now()
				commit()
				samples = append(samples, time.Since(start))
			}
			position, err := r.Position(ctx, origin)
			if err != nil || position != seq {
				b.Fatalf("origin position = %d, want %d (%v)", position, seq, err)
			}
			slices.Sort(samples)
			for _, p := range []int{50, 95, 99} {
				b.ReportMetric(float64(samples[(len(samples)*p+99)/100-1])/float64(time.Millisecond), "ms/p"+strconv.Itoa(p))
			}
		})
	}
}
