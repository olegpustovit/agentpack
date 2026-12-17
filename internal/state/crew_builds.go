package state

import (
	"context"
	"crypto/rand"
	"crypto/sha256"
	"database/sql"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"slices"
	"strings"
	"time"
	"unicode/utf8"

	"github.com/olegpustovit/agentpack/internal/crew"
)

// crewBuildStartDeadline is how long a start with an unknown outcome may hold a Build slot without a session.
const crewBuildStartDeadline = 10 * time.Minute

type CrewBuildBrief struct {
	ProjectKey string `json:"project_key"`
	Machine    string `json:"machine,omitempty"`
	Objective  string `json:"objective"`
	DoneWhen   string `json:"done_when"`
	Verify     string `json:"verify,omitempty"`
}

type CrewBuild struct {
	CrewBuildBrief
	ThreadID  string `json:"thread_id"`
	AgentID   string `json:"agent_id"`
	Harness   string `json:"harness"`
	SessionID string `json:"session_id,omitempty"`
	Title     string `json:"title"`
	State     string `json:"state"`
	Result    string `json:"result,omitempty"`
}

// CrewBuildLaunch carries a reserved session to submit; an empty ID means no launch.
type CrewBuildLaunch struct {
	CrewBuild
	Replay bool
}

var (
	ErrCrewBuildsOff  = errors.New("builds are set to Never for this agent")
	ErrCrewBuildScope = errors.New("project or machine is excluded from this agent's Build scope")
	ErrCrewNoCheckout = errors.New("no available checkout of this project")
)

// CrewCheckout is one eligible project checkout on one machine.
type CrewCheckout struct {
	ProjectKey, Machine, Directory string
}

// CrewBuildCheckouts lists the account's Build checkouts, newest first: a visible, non-shell chat folder with a
// project key on this node or a known mesh peer, never a Crew agent workspace. Discovery, approval and the
// target's claim all read this list, so they agree on eligibility. Empty filters match everything.
func (s *Store) CrewBuildCheckouts(ctx context.Context, account, projectKey, machine string) ([]CrewCheckout, error) {
	return crewBuildCheckouts(ctx, s.Reader, account, projectKey, machine)
}

func crewBuildCheckouts(ctx context.Context, q crewQueryer, account, projectKey, machine string) ([]CrewCheckout, error) {
	rows, err := q.QueryContext(ctx, `SELECT project_key,node_id,directory FROM sessions
 WHERE hidden=0 AND transport<>'shell' AND project_key<>'' AND directory<>''
  AND (?='' OR project_key=?) AND (?='' OR node_id=?)
  AND (node_id=`+LocalNodeSQL+` OR node_id IN (SELECT node_id FROM mesh_nodes))
  AND (crew_link='' AND account_private=0 OR CASE WHEN json_valid(started_by) THEN coalesce(json_extract(started_by,'$.incarnation')=nullif(?,''),0) ELSE 0 END)
  AND directory NOT IN (SELECT directory FROM sessions WHERE crew_link LIKE '%"turn_chat":true%')
 GROUP BY project_key,node_id,directory ORDER BY max(last_used) DESC,project_key,node_id,directory LIMIT 2000`,
		projectKey, projectKey, machine, machine, account)
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	var out []CrewCheckout
	for rows.Next() {
		var c CrewCheckout
		if err := rows.Scan(&c.ProjectKey, &c.Machine, &c.Directory); err != nil {
			return nil, err
		}
		out = append(out, c)
	}
	return out, rows.Err()
}

// AllowsBuild applies the owner's scope: exclusions always apply, and a non-empty legacy projects list still
// restricts Builds to its projects and machines. An empty machine checks only the project.
func (a CrewAgent) AllowsBuild(project, machine string) bool {
	if slices.Contains(a.ExcludeProjects, project) || machine != "" && slices.Contains(a.ExcludeMachines, machine) {
		return false
	}
	if len(a.Projects) == 0 {
		return true
	}
	return slices.ContainsFunc(a.Projects, func(p CrewProject) bool {
		return p.ProjectKey == project && (machine == "" || slices.Contains(p.Machines, machine))
	})
}

// CrewBuildScope lists the projects and machines an agent may build in, newest first.
func (s *Store) CrewBuildScope(ctx context.Context, agent CrewAgent) ([]CrewProject, error) {
	checkouts, err := s.CrewBuildCheckouts(ctx, agent.Account, "", "")
	if err != nil {
		return nil, err
	}
	var scope []CrewProject
	for _, c := range checkouts {
		if !agent.AllowsBuild(c.ProjectKey, c.Machine) {
			continue
		}
		i := slices.IndexFunc(scope, func(p CrewProject) bool { return p.ProjectKey == c.ProjectKey })
		if i < 0 {
			scope = append(scope, CrewProject{ProjectKey: c.ProjectKey})
			i = len(scope) - 1
		}
		if !slices.Contains(scope[i].Machines, c.Machine) {
			scope[i].Machines = append(scope[i].Machines, c.Machine)
		}
	}
	return scope, nil
}

// crewBuildGrant picks the machine for a Build: the requested one, or the newest eligible checkout.
func crewBuildGrant(ctx context.Context, q crewQueryer, account string, agent CrewAgent, brief CrewBuildBrief) (string, error) {
	if agent.Builds != "ask" && agent.Builds != "auto" {
		return "", ErrCrewBuildsOff
	}
	if !agent.AllowsBuild(brief.ProjectKey, brief.Machine) {
		return "", ErrCrewBuildScope
	}
	checkouts, err := crewBuildCheckouts(ctx, q, account, brief.ProjectKey, brief.Machine)
	if err != nil {
		return "", err
	}
	excluded := false
	for _, c := range checkouts {
		if agent.AllowsBuild(c.ProjectKey, c.Machine) {
			return c.Machine, nil
		}
		excluded = true
	}
	if excluded {
		return "", ErrCrewBuildScope
	}
	return "", ErrCrewNoCheckout
}

func crewBuildTitle(objective string) string {
	title, _, _ := strings.Cut(strings.TrimSpace(objective), "\n")
	for i := range title {
		if i > 120 {
			return strings.TrimSpace(title[:i]) + "…"
		}
	}
	return strings.TrimSpace(title)
}

func reserveCrewBuild(ctx context.Context, tx *sql.Tx, account string, agent CrewAgent, build CrewBuild) (CrewBuild, error) {
	var active int
	if err := tx.QueryRowContext(ctx, `SELECT count(*) FROM crew_items WHERE account=? AND kind='build' AND author_kind='agent' AND author_id=?
  AND json_extract(body,'$.state') IN ('unknown','starting','working','needs_you')`, account, agent.ID).Scan(&active); err != nil {
		return build, err
	}
	if active >= agent.BuildsMax {
		return build, ErrCrewBuildLimit
	}
	var token [16]byte
	rand.Read(token[:])
	build.SessionID, build.State = "session-"+hex.EncodeToString(token[:]), "unknown"
	return build, nil
}

func (s *Store) RequestCrewBuild(ctx context.Context, binding crew.Binding, brief CrewBuildBrief) (CrewItem, CrewBuildLaunch, error) {
	var item CrewItem
	var build CrewBuild
	var launch CrewBuildLaunch
	raw, _ := json.Marshal(brief)
	if !binding.Valid() || brief.ProjectKey == "" || strings.TrimSpace(brief.Objective) == "" || strings.TrimSpace(brief.DoneWhen) == "" || len(raw) > 24<<10 {
		return item, launch, ErrCrewInvalid
	}
	op := fmt.Sprintf("build:%x", sha256.Sum256(append([]byte(binding.TurnID+"\x00"), raw...)))
	err := s.crewWrite(WithCrewBinding(ctx, binding), binding.AccountID, func(tx *sql.Tx) error {
		agent, err := crewActiveMember(ctx, tx, binding.AccountID, binding.ThreadID, binding.AgentID)
		if err != nil {
			return err
		}
		item, err = scanCrewItem(tx.QueryRowContext(ctx, crewItems+" AND op_id=?", binding.AccountID, binding.ThreadID, op))
		if err == nil {
			return nil
		}
		if !errors.Is(err, ErrCrewNotFound) {
			return err
		}
		machine, err := crewBuildGrant(ctx, tx, binding.AccountID, agent, brief)
		if err != nil {
			return err
		}
		brief.Machine = machine
		build = CrewBuild{CrewBuildBrief: brief, ThreadID: binding.ThreadID, AgentID: binding.AgentID, Harness: agent.Harness, Title: crewBuildTitle(brief.Objective), State: "requested"}
		item = CrewItem{ThreadID: binding.ThreadID, AuthorKind: "agent", AuthorID: binding.AgentID, Kind: "build_request", OpID: op}
		if agent.Builds == "auto" {
			build, err = reserveCrewBuild(ctx, tx, binding.AccountID, agent, build)
			if err != nil {
				return err
			}
			item.Kind = "build"
			launch = CrewBuildLaunch{CrewBuild: build}
		}
		item.Body, _ = json.Marshal(build)
		item, _, err = appendCrewItem(ctx, tx, binding.AccountID, item)
		return err
	})
	return item, launch, err
}

func updateCrewBuild(ctx context.Context, tx *sql.Tx, account string, item *CrewItem, build CrewBuild) error {
	item.Body, _ = json.Marshal(build)
	_, err := tx.ExecContext(ctx, "UPDATE crew_items SET body=? WHERE account=? AND thread_id=? AND seq=?", string(item.Body), account, item.ThreadID, item.Seq)
	return err
}

func (s *Store) AnswerCrewBuild(ctx context.Context, account, thread string, seq int64, opID, value string) (CrewItem, CrewBuildLaunch, error) {
	var item CrewItem
	var build CrewBuild
	var launch CrewBuildLaunch
	err := s.crewWrite(ctx, account, func(tx *sql.Tx) error {
		request, err := scanCrewItem(tx.QueryRowContext(ctx, crewItems+" AND seq=?", account, thread, seq))
		if err != nil {
			return err
		}
		if request.AuthorKind != "agent" || request.Kind != "build_request" && request.Kind != "build" {
			return ErrCrewNotFound
		}
		value = strings.ToLower(strings.TrimSpace(value))
		answer := CrewItem{ThreadID: thread, AuthorKind: "owner", AuthorID: account, Kind: "answer", ReplyTo: seq, OpID: opID}
		answer.Body, _ = json.Marshal(struct {
			Value string `json:"value"`
		}{value})
		var duplicate bool
		item, duplicate, err = appendCrewItem(ctx, tx, account, answer)
		if err != nil {
			return err
		}
		if duplicate {
			switch value {
			case "start":
				request, err = scanCrewItem(tx.QueryRowContext(ctx, crewItems+" AND op_id=?", account, thread, "launch:"+request.ID))
				if err != nil {
					return err
				}
			case "retry":
			default:
				return nil
			}
			item = request
		}
		if err := json.Unmarshal(request.Body, &build); err != nil {
			return err
		}
		if duplicate && build.State != "unknown" {
			return nil
		}
		switch {
		case request.Kind == "build_request" && build.State == "requested" && value == "not now":
			build.State = "declined"
		case request.Kind == "build_request" && build.State == "requested" && value == "start", request.Kind == "build" && build.State == "unknown" && (value == "retry" || duplicate):
			agent, err := crewActiveMember(ctx, tx, account, thread, request.AuthorID)
			if err != nil {
				return err
			}
			if _, err := crewBuildGrant(ctx, tx, account, agent, build.CrewBuildBrief); err != nil {
				return err
			}
			if request.Kind == "build" {
				item = request
				launch = CrewBuildLaunch{CrewBuild: build, Replay: true}
				return nil
			}
			build, err = reserveCrewBuild(ctx, tx, account, agent, build)
			if err != nil {
				return err
			}
			requestBuild := build
			requestBuild.State = "accepted"
			if err := updateCrewBuild(ctx, tx, account, &request, requestBuild); err != nil {
				return err
			}
			body, _ := json.Marshal(build)
			item, _, err = appendCrewItem(ctx, tx, account, CrewItem{ThreadID: thread, AuthorKind: "agent", AuthorID: request.AuthorID, Kind: "build", Body: body, ReplyTo: seq, OpID: "launch:" + request.ID})
			launch = CrewBuildLaunch{CrewBuild: build}
			return err
		default:
			return ErrCrewConflict
		}
		return updateCrewBuild(ctx, tx, account, &request, build)
	})
	return item, launch, err
}

// CrewBuildsToReconcile finds changed sessions and repairs results left stale by older writers.
func (s *Store) CrewBuildsToReconcile(ctx context.Context, repair bool) ([]CrewBuildRef, error) {
	rows, err := s.Reader.QueryContext(ctx, `SELECT account,thread_id,seq FROM crew_items i
  WHERE kind='build' AND author_kind='agent' AND json_extract(body,'$.state') IN ('unknown','starting','working','needs_you')`+crewAccount+`
  AND thread_id IN (SELECT id FROM crew_threads WHERE node_id=`+LocalNodeSQL+`)
  AND EXISTS(SELECT 1 FROM sessions s WHERE s.id=json_extract(i.body,'$.session_id') AND
   (json_extract(i.body,'$.state')<>s.conversation_state OR s.ended_at<>0))
  UNION ALL
  SELECT account,thread_id,seq FROM crew_items i
  WHERE kind='build' AND author_kind='agent' AND json_extract(body,'$.state')='unknown' AND at<?`+crewAccount+`
  AND thread_id IN (SELECT id FROM crew_threads WHERE node_id=`+LocalNodeSQL+`)
  AND NOT EXISTS(SELECT 1 FROM sessions s WHERE s.id=json_extract(i.body,'$.session_id'))
  UNION ALL
  SELECT b.account,b.thread_id,b.seq FROM crew_items r
  JOIN crew_items b ON b.thread_id=r.thread_id AND b.seq=r.reply_to AND b.account=r.account
  WHERE ? AND r.kind='build' AND r.author_kind='system' AND json_extract(r.body,'$.state')='needs_you'
    AND b.kind='build' AND b.author_kind='agent' AND json_extract(b.body,'$.state') IN ('finished','failed')
    AND b.thread_id IN (SELECT id FROM crew_threads WHERE node_id=`+LocalNodeSQL+`)
    AND r.op_id='result:'||b.id AND b.account IN (SELECT incarnation FROM users WHERE disabled=0)`, time.Now().Add(-crewBuildStartDeadline).UnixMilli(), repair)
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	var refs []CrewBuildRef
	for rows.Next() {
		var ref CrewBuildRef
		if err := rows.Scan(&ref.Account, &ref.Thread, &ref.Seq); err != nil {
			return nil, err
		}
		refs = append(refs, ref)
	}
	return refs, rows.Err()
}

type CrewBuildRef struct {
	Account, Thread string
	Seq             int64
}

func (s *Store) UpdateCrewBuildStart(ctx context.Context, ref CrewBuildRef, status string) (CrewItem, error) {
	var item CrewItem
	err := s.crewWrite(ctx, ref.Account, func(tx *sql.Tx) error {
		if _, err := crewWritableThread(ctx, tx, ref.Account, ref.Thread, false); err != nil {
			return err
		}
		var err error
		item, err = scanCrewItem(tx.QueryRowContext(ctx, crewItems+" AND seq=?", ref.Account, ref.Thread, ref.Seq))
		if err != nil {
			return err
		}
		var build CrewBuild
		if err := json.Unmarshal(item.Body, &build); err != nil {
			return err
		}
		if build.State != "unknown" {
			return nil
		}
		build.State = status
		return updateCrewBuild(ctx, tx, ref.Account, &item, build)
	})
	return item, err
}

// ReconcileCrewBuild commits the session state, its first result, and the wake together.
func (s *Store) ReconcileCrewBuild(ctx context.Context, ref CrewBuildRef) error {
	return s.crewWrite(ctx, ref.Account, func(tx *sql.Tx) error {
		if _, err := crewWritableThread(ctx, tx, ref.Account, ref.Thread, false); err != nil {
			return err
		}
		item, err := scanCrewItem(tx.QueryRowContext(ctx, crewItems+" AND seq=?", ref.Account, ref.Thread, ref.Seq))
		if err != nil {
			return err
		}
		var build CrewBuild
		if err := json.Unmarshal(item.Body, &build); err != nil {
			return err
		}
		if build.State == "finished" || build.State == "failed" {
			return repairCrewBuildResult(ctx, tx, ref, item, build)
		}
		var status string
		var ended int64
		err = tx.QueryRowContext(ctx, `SELECT conversation_state,ended_at FROM sessions
   WHERE id=? AND json_extract(started_by,'$.incarnation')=?
    AND json_extract(crew_link,'$.thread_id')=? AND json_extract(crew_link,'$.agent_id')=?`,
			build.SessionID, ref.Account, ref.Thread, build.AgentID).Scan(&status, &ended)
		switch {
		case errors.Is(err, sql.ErrNoRows):
			// A start whose outcome was unknown and left no session never ran; free the agent's Build slot.
			// shortcut: a target that did start it but stayed unreachable past the deadline is reported failed; match late sessions if that happens.
			if build.State != "unknown" || item.At >= time.Now().Add(-crewBuildStartDeadline).UnixMilli() {
				return nil
			}
			status = "failed"
		case err != nil:
			return err
		}
		var prompt, end int64
		if status == "idle" || status == "needs_you" || ended != 0 {
			if err := tx.QueryRowContext(ctx, `SELECT coalesce(max(seq) FILTER (WHERE kind='prompt'),0),
    coalesce(max(seq) FILTER (WHERE kind='turn_end'),0) FROM conversation_events WHERE session_id=? AND kind IN ('prompt','turn_end')`, build.SessionID).Scan(&prompt, &end); err != nil {
				return err
			}
			switch {
			case status != "needs_you" && prompt > 0 && end > prompt:
				status = "finished"
			case ended != 0:
				status = "failed"
			case status == "needs_you":
			case build.State == "unknown":
				status = "starting"
			default:
				return nil
			}
		}
		switch status {
		case "starting", "working", "needs_you", "finished", "failed":
		default:
			return nil
		}
		if status == build.State {
			return nil
		}
		build.State = status
		op := "result:" + item.ID
		old, err := scanCrewItem(tx.QueryRowContext(ctx, crewItems+" AND op_id=?", ref.Account, ref.Thread, op))
		if err != nil && !errors.Is(err, ErrCrewNotFound) {
			return err
		}
		publish := status == "needs_you" || status == "finished" || status == "failed"
		if publish {
			build.Result, err = crewBuildSummary(ctx, tx, build.SessionID, prompt)
			if err != nil {
				return err
			}
		}
		result := crewBuildResult(build)
		if old.ID != "" {
			if err := updateCrewBuild(ctx, tx, ref.Account, &old, result); err != nil {
				return err
			}
		} else if publish {
			thread, err := scanCrewThread(tx.QueryRowContext(ctx, crewThreads+" AND id=?", ref.Account, ref.Thread))
			if err != nil {
				return err
			}
			if thread.ArchivedAt == 0 {
				body, _ := json.Marshal(result)
				posted, _, err := appendCrewItem(ctx, tx, ref.Account, CrewItem{ThreadID: ref.Thread, AuthorKind: "system", Kind: "build", Body: body, ReplyTo: item.Seq, OpID: op})
				if err != nil {
					return err
				}
				if _, err := crewActiveMember(ctx, tx, ref.Account, ref.Thread, build.AgentID); err == nil {
					if _, err := enqueueCrewTurn(ctx, tx, ref.Account, CrewTurn{ID: "route:" + posted.ID, ThreadID: ref.Thread, AgentID: build.AgentID, TriggerSeq: posted.Seq}); err != nil {
						return err
					}
				} else if !errors.Is(err, ErrCrewConflict) && !errors.Is(err, ErrCrewNotFound) {
					return err
				}
			}
		}
		return updateCrewBuild(ctx, tx, ref.Account, &item, build)
	})
}

func repairCrewBuildResult(ctx context.Context, tx *sql.Tx, ref CrewBuildRef, item CrewItem, build CrewBuild) error {
	old, err := scanCrewItem(tx.QueryRowContext(ctx, crewItems+" AND op_id=?", ref.Account, ref.Thread, "result:"+item.ID))
	if errors.Is(err, ErrCrewNotFound) {
		return nil
	}
	if err != nil {
		return err
	}
	return updateCrewBuild(ctx, tx, ref.Account, &old, crewBuildResult(build))
}

func crewBuildResult(build CrewBuild) CrewBuild {
	return CrewBuild{CrewBuildBrief: CrewBuildBrief{ProjectKey: build.ProjectKey, Machine: build.Machine}, SessionID: build.SessionID,
		ThreadID: build.ThreadID, AgentID: build.AgentID, Title: build.Title, State: build.State, Result: build.Result}
}

func crewBuildSummary(ctx context.Context, tx *sql.Tx, id string, after int64) (string, error) {
	// The final answer follows the last tool call in the current turn.
	rows, err := tx.QueryContext(ctx, `SELECT substr(json_extract(body,'$.payload.text.text'),1,4096) FROM conversation_events
  WHERE session_id=? AND seq>max(?,coalesce((SELECT max(seq) FROM conversation_events WHERE session_id=? AND kind='tool_call'
   AND json_extract(body,'$.payload._subagent') IS NULL),0)) AND kind='agent_message_chunk'
   AND json_type(body,'$.payload.text.text')='text' AND json_extract(body,'$.payload._subagent') IS NULL ORDER BY seq`, id, after, id)
	if err != nil {
		return "", err
	}
	defer rows.Close()
	var summary strings.Builder
	for summary.Len() < 4096 && rows.Next() {
		var chunk string
		if err := rows.Scan(&chunk); err != nil {
			return "", err
		}
		if len(chunk) > 4096-summary.Len() {
			chunk = chunk[:4096-summary.Len()]
			for !utf8.ValidString(chunk) {
				chunk = chunk[:len(chunk)-1]
			}
			return strings.TrimSpace(summary.String() + chunk), rows.Err()
		}
		summary.WriteString(chunk)
	}
	return strings.TrimSpace(summary.String()), rows.Err()
}
