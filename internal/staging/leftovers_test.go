package staging

import (
	"testing"
	"time"
)

func TestOrphanSweepsCoalesceAndRetry(t *testing.T) {
	schedule := orphanSweepSchedule{next: make(map[orphanSweepKey]time.Time)}
	key := orphanSweepKey{parent: "staging", prefix: "agentpack-"}
	now := time.Unix(1, 0)
	if !schedule.claim(key, now) || schedule.claim(key, now.Add(2*orphanSweepInterval)) {
		t.Fatal("an in-flight sweep must exclude other sweeps for the same parent and prefix")
	}
	if !schedule.claim(orphanSweepKey{parent: "codex"}, now) {
		t.Fatal("an independent directory was blocked")
	}
	schedule.finish(key, now)
	if schedule.claim(key, now.Add(orphanSweepInterval-time.Nanosecond)) || !schedule.claim(key, now.Add(orphanSweepInterval)) {
		t.Fatal("a completed sweep must defer another sweep for one interval")
	}
}
