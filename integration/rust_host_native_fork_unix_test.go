//go:build linux || darwin

package integration

import (
	"context"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/harness"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/session"
	packsync "github.com/olegpustovit/agentpack/internal/sync"
)

func TestRustNativeForkGoParity(t *testing.T) {
	t.Setenv("AGENTPACK_TEST_ACP", "")
	t.Setenv("AGENTPACK_IMPL_PM", "go")
	const adapter = `#!/bin/sh
if [ "$1" = --version ]; then echo 1.0.0; exit; fi
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*) result='{"protocolVersion":1,"agentCapabilities":{"loadSession":true,"sessionCapabilities":{"fork":{}}}}' ;;
    *'"method":"session/list"'*)
      printf 'list\n' >> list-calls
      result=$(printf '{"sessions":[{"sessionId":"fixture-listed","cwd":"%s","title":"Local fixture"},{"sessionId":"fixture-archived","cwd":"%s"}]}' "$PWD" "$PWD") ;;
    *'"method":"session/new"'*)
      if [ -f pause-start ]; then
        : > start-paused
        while [ -f pause-start ]; do sleep 0.02; done
      fi
      result='{"sessionId":"fixture-native-source"}' ;;
    *'"method":"session/fork"'*'"sessionId":"fixture-native-source"'*) echo fork >> fork-calls; result='{"sessionId":"fixture-native-child"}' ;;
    *'"method":"session/load"'*'"sessionId":"fixture-native-child"'*) echo load >> fork-calls; result='{}' ;;
    *) exit 9 ;;
  esac
  printf '{"jsonrpc":"2.0","id":%s,"result":%s}\n' "$id" "$result"
done
`
	project, lanes := startOpenCodeParity(t, adapter)
	// The Go fixture starts its worker directly. The Go launcher stages OpenCode beforehand.
	target := harness.OpenCode
	if _, _, err := packsync.NewService().SyncForLaunchOptions(t.Context(), project, packsync.SyncOptions{Mode: "default", Target: &target, WorkspaceRoot: project}); err != nil {
		t.Fatal(err)
	}
	client := &http.Client{Timeout: 5 * time.Second, Transport: &http.Transport{}}
	t.Cleanup(client.CloseIdleConnections)
	if goParityFixtureDir(t) != "" {
		recordGoParity(t, "files.json", captureStagingReplayTree(t, project, "project", strings.NewReplacer(project, "$ROOT/project")))
	}
	const source = "session-11111111111111111111111111111111"
	const fork = "session-22222222222222222222222222222222"
	file := filepath.Join(project, "fork-calls")
	for _, lane := range lanes {
		t.Run(filepath.Base(lane.home), func(t *testing.T) {
			post := func(path, body string) session.SessionInfo {
				t.Helper()
				origin := "http://" + lane.record.Address
				req, err := http.NewRequestWithContext(t.Context(), "POST", origin+path, strings.NewReader(body))
				if err != nil {
					t.Fatal(err)
				}
				req.Header.Set("Origin", origin)
				req.AddCookie(&http.Cookie{Name: "agentpack_session", Value: "owner"})
				res, err := client.Do(req)
				if err != nil {
					t.Fatal(err)
				}
				defer res.Body.Close()
				data, err := io.ReadAll(res.Body)
				if err != nil {
					t.Fatal(err)
				}
				if res.StatusCode != 200 {
					t.Fatalf("%s %s: %d %s", filepath.Base(lane.home), path, res.StatusCode, data)
				}
				var info session.SessionInfo
				if err := json.Unmarshal(data, &info); err != nil {
					t.Fatal(err)
				}
				return info
			}
			stopAtCleanup(t, []string{lane.home}, source)
			stopAtCleanup(t, []string{lane.home}, fork)
			if started := post("/api/sessions", fmt.Sprintf(`{"id":%q,"directory":%q,"harness":"opencode","mode":"default","transport":"acp","tools":false}`, source, project)); started.ID != source {
				t.Fatalf("source start returned %s", started.ID)
			}
			store := openCrewThreadStore(t, lane.home)
			awaitNative := func(id, want string) string {
				t.Helper()
				ctx, cancel := context.WithTimeout(t.Context(), 5*time.Second)
				defer cancel()
				ticker := time.NewTicker(10 * time.Millisecond)
				defer ticker.Stop()
				for {
					var got string
					if err := store.Reader.QueryRowContext(ctx, "SELECT agent_session_id FROM sessions WHERE id=?", id).Scan(&got); err != nil {
						t.Fatal(err)
					}
					if got == want {
						awaitFixtureFile(t, ctx, filepath.Join(lane.home, "network", "sessions", id, "worker.json"))
						return got
					}
					select {
					case <-ctx.Done():
						t.Fatalf("session %s saved native ID %q, want %q", id, got, want)
					case <-ticker.C:
					}
				}
			}
			sourceNative := awaitNative(source, "fixture-native-source")
			identity, err := network.FolderIdentity(project)
			if err != nil {
				t.Fatal(err)
			}
			const archived = "session-archived-native"
			info := session.SessionInfo{ID: archived, Directory: project, Harness: "opencode", Mode: "default", Transport: "acp", FolderID: identity, AgentSessionID: "fixture-archived"}
			if err := session.UpsertSession(t.Context(), store.DB, info); err != nil {
				t.Fatal(err)
			}
			if _, err := store.DB.Exec("UPDATE sessions SET archived_at=1 WHERE id=?", archived); err != nil {
				t.Fatal(err)
			}
			path := "/api/agent-sessions?directory=" + url.QueryEscape(project) + "&harness=opencode&explicit=1"
			listCalls := filepath.Join(project, "list-calls")
			for range 2 {
				origin := "http://" + lane.record.Address
				req, err := http.NewRequestWithContext(t.Context(), "GET", origin+path, nil)
				if err != nil {
					t.Fatal(err)
				}
				req.AddCookie(&http.Cookie{Name: "agentpack_session", Value: "owner"})
				res, err := client.Do(req)
				if err != nil {
					t.Fatal(err)
				}
				body, err := io.ReadAll(res.Body)
				res.Body.Close()
				var got struct{ Sessions []network.AgentSession }
				if err != nil || res.StatusCode != 200 || json.Unmarshal(body, &got) != nil || len(got.Sessions) != 1 {
					t.Fatalf("native listing returned %d %s: %v", res.StatusCode, body, err)
				}
				if row := got.Sessions[0]; row.ID != "fixture-listed" || row.Title != "Local fixture" || !row.Reachable || row.NodeID == "" {
					t.Fatalf("native listing returned %+v", row)
				}
			}
			if calls, err := os.ReadFile(listCalls); err != nil || string(calls) != "list\n" {
				t.Fatalf("native listing calls %q: %v", calls, err)
			}
			if err := os.Remove(listCalls); err != nil {
				t.Fatal(err)
			}
			post("/api/sessions/"+source+"/stop", "")
			waitWorkerGone(t, lane.home, source)
			if started := post("/api/sessions/"+source+"/fork", fmt.Sprintf(`{"id":%q}`, fork)); started.ID != fork {
				t.Fatalf("fork start returned %s", started.ID)
			}
			native := awaitNative(fork, "fixture-native-child")
			calls, err := os.ReadFile(file)
			if err != nil || string(calls) != "fork\nload\n" {
				t.Fatalf("%s native calls %q: %v", filepath.Base(lane.home), calls, err)
			}
			if lane.home == lanes[0].home && goParityFixtureDir(t) != "" {
				recordGoParity(t, "fork.json", []any{map[string]any{"adapter": adapter, "source": source, "source_native": sourceNative, "fork": fork, "native": native, "calls": string(calls)}})
			}
			if err := os.Remove(file); err != nil {
				t.Fatal(err)
			}
			// Stop the fork worker while the scratch gateway and adapter are still reachable.
			post("/api/sessions/"+fork+"/stop", "")
			waitWorkerGone(t, lane.home, fork)
			t.Run("stop before worker ready", func(t *testing.T) {
				const pending = "session-33333333333333333333333333333333"
				stopAtCleanup(t, []string{lane.home}, pending)
				pause, paused := filepath.Join(project, "pause-start"), filepath.Join(project, "start-paused")
				t.Cleanup(func() { _ = os.Remove(pause); _ = os.Remove(paused) })
				if err := os.WriteFile(pause, nil, 0600); err != nil {
					t.Fatal(err)
				}
				post("/api/sessions", fmt.Sprintf(`{"id":%q,"directory":%q,"harness":"opencode","mode":"default","transport":"acp","tools":false}`, pending, project))
				ctx, cancel := context.WithTimeout(t.Context(), 5*time.Second)
				defer cancel()
				awaitFixtureFile(t, ctx, paused)
				post("/api/sessions/"+pending+"/stop", "")
				for {
					var ended, failures int
					err := store.Reader.QueryRowContext(ctx, "SELECT ended_at,(SELECT count(*) FROM conversation_events WHERE session_id=? AND kind='notice') FROM sessions WHERE id=?", pending, pending).Scan(&ended, &failures)
					if err != nil {
						t.Fatal(err)
					}
					if ended != 0 {
						if failures != 0 {
							t.Fatalf("stopping a pending chat recorded %d failure notices", failures)
						}
						break
					}
					select {
					case <-time.After(10 * time.Millisecond):
					case <-ctx.Done():
						t.Fatal("pending chat did not end after stop")
					}
				}
				waitWorkerGone(t, lane.home, pending)
			})
		})
	}
}
