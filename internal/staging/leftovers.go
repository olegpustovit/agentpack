package staging

import (
	"os"
	"path/filepath"
	"strings"
	"sync"
	"time"

	"github.com/olegpustovit/agentpack/internal/harness/registry"
	"github.com/olegpustovit/agentpack/internal/paths"
)

// MarkProjectDirectories records the project's path in the directories its
// staging lives in outside $AGENTPACK_HOME. Every rebuild marks them so they can
// be recognised as left over once the project is deleted.
func MarkProjectDirectories(projectRoot string) {
	if staging, _, err := paths.StagingProjectDir(projectRoot); err == nil {
		_ = paths.MarkProjectDirectory(staging, projectRoot)
	}
	for _, candidate := range registry.All() {
		if candidate.ProjectTempDir == nil {
			continue
		}
		if homes, err := candidate.ProjectTempDir(projectRoot); err == nil {
			_ = paths.MarkProjectDirectory(homes, projectRoot)
		}
	}
}

// RemoveOrphanedProjectDirectories removes what deleted projects left behind:
// /tmp/agentpack-<hash> staging trees and the Codex homes under /var/tmp/ap-c.
// Only a directory that agentpack marked, and whose project directory no
// longer exists, is removed. A generation leased by a running session is left
// for a later run. Failures are ignored.
func RemoveOrphanedProjectDirectories(projectRoot string, launch bool) {
	// The system temporary directory holds each project's staging
	// (agentpack-<hash>) when no staging root is configured.
	sweepOrphans(os.TempDir(), "agentpack-", launch)
	for _, candidate := range registry.All() {
		if candidate.ProjectTempDir == nil {
			continue
		}
		homes, err := candidate.ProjectTempDir(projectRoot)
		if err != nil {
			continue
		}
		sweepOrphans(filepath.Dir(homes), "", launch)
	}
}

const orphanSweepInterval = time.Minute

type orphanSweepKey struct{ parent, prefix string }

type orphanSweepSchedule struct {
	mu   sync.Mutex
	next map[orphanSweepKey]time.Time
}

var orphanSweeps = orphanSweepSchedule{next: make(map[orphanSweepKey]time.Time)}

func (s *orphanSweepSchedule) claim(key orphanSweepKey, now time.Time) bool {
	s.mu.Lock()
	defer s.mu.Unlock()
	if next, exists := s.next[key]; exists && (next.IsZero() || now.Before(next)) {
		return false
	}
	s.next[key] = time.Time{} // Running. Even a slow scan owns this directory until it finishes.
	return true
}

func (s *orphanSweepSchedule) finish(key orphanSweepKey, now time.Time) {
	s.mu.Lock()
	s.next[key] = now.Add(orphanSweepInterval)
	s.mu.Unlock()
}

// Rebuilds can finish faster than a sweep of the system temp directory. Share
// one sweep per parent among launches in this process and allow later retries.
func sweepOrphans(parent, prefix string, launch bool) {
	if launch {
		key := orphanSweepKey{parent, prefix}
		if !orphanSweeps.claim(key, time.Now()) {
			return
		}
		defer func() { orphanSweeps.finish(key, time.Now()) }()
	}
	for _, orphan := range paths.OrphanedProjectDirectories(parent) {
		if strings.HasPrefix(filepath.Base(orphan), prefix) && !paths.GenerationLeasesInUse(orphan) {
			_ = os.RemoveAll(orphan)
		}
	}
}
