//go:build linux || darwin

package integration

import (
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/harness"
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
    *'"method":"session/new"'*) result='{"sessionId":"fixture-native-source"}' ;;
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
			awaitStart(t, store.Reader, source, 0)
			if started := post("/api/sessions/"+source+"/fork", fmt.Sprintf(`{"id":%q}`, fork)); started.ID != fork {
				t.Fatalf("fork start returned %s", started.ID)
			}
			awaitStart(t, store.Reader, fork, 0)
			var native string
			if err := store.Reader.QueryRow("SELECT agent_session_id FROM sessions WHERE id=?", fork).Scan(&native); err != nil || native != "fixture-native-child" {
				t.Fatalf("%s fork saved native ID %q: %v", filepath.Base(lane.home), native, err)
			}
			calls, err := os.ReadFile(file)
			if err != nil || string(calls) != "fork\nload\n" {
				t.Fatalf("%s native calls %q: %v", filepath.Base(lane.home), calls, err)
			}
			if lane.home == lanes[0].home && goParityFixtureDir(t) != "" {
				recordGoParity(t, "fork.json", []any{map[string]any{"adapter": adapter, "source": source, "fork": fork, "native": native, "calls": string(calls)}})
			}
			if err := os.Remove(file); err != nil {
				t.Fatal(err)
			}
			// Stop both workers while the scratch gateway and the adapter are still reachable.
			post("/api/sessions/"+fork+"/stop", "")
			post("/api/sessions/"+source+"/stop", "")
			waitWorkerGone(t, lane.home, fork)
			waitWorkerGone(t, lane.home, source)
		})
	}
}
