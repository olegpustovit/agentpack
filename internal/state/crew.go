package state

import (
	"context"
	"crypto/rand"
	"database/sql"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"slices"
	"strings"
	"time"

	"github.com/olegpustovit/agentpack/internal/crew"
)

var (
	ErrCrewNotFound      = errors.New("crew record not found")
	ErrCrewConflict      = errors.New("crew record changed")
	ErrCrewThreadOffline = errors.New("crew thread owner unavailable")
	ErrCrewInvalid       = errors.New("invalid crew record")
	ErrCrewBusy          = errors.New("crew thread already has a live turn")
	ErrCrewBuildLimit    = fmt.Errorf("%w: concurrent build limit reached", ErrCrewBusy)
)

type crewQueryer interface {
	QueryRowContext(context.Context, string, ...any) *sql.Row
	QueryContext(context.Context, string, ...any) (*sql.Rows, error)
}

type crewScanner interface{ Scan(...any) error }

func crewScan(err error) error {
	if errors.Is(err, sql.ErrNoRows) {
		return ErrCrewNotFound
	}
	return err
}

func scanCrewJSON(row crewScanner, target any, columns ...any) error {
	var raw string
	if err := row.Scan(append(columns, &raw)...); err != nil {
		return crewScan(err)
	}
	return json.Unmarshal([]byte(raw), target)
}

func crewList[T any](ctx context.Context, db crewQueryer, scan func(crewScanner) (T, error), query string, args ...any) ([]T, error) {
	rows, err := db.QueryContext(ctx, query, args...)
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	values := []T{}
	for rows.Next() {
		value, err := scan(rows)
		if err != nil {
			return nil, err
		}
		values = append(values, value)
	}
	return values, rows.Err()
}

func crewJSON(ctx context.Context, tx *sql.Tx, value any, query string, args ...any) error {
	data, err := json.Marshal(value)
	if err != nil {
		return err
	}
	_, err = tx.ExecContext(ctx, query, append([]any{string(data)}, args...)...)
	return err
}

// crewAccount is appended to account-scoped reads so an account removed by a
// reset immediately loses access, even if a caller cached its old ID.
const crewAccount = " AND account<>'' AND account IN (SELECT incarnation FROM users WHERE disabled=0)"

func (s *Store) crewWrite(ctx context.Context, account string, run func(*sql.Tx) error) error {
	return Transaction(ctx, s.DB, func(tx *sql.Tx) error {
		var allowed bool
		if err := tx.QueryRowContext(ctx, "SELECT EXISTS(SELECT 1 FROM users WHERE incarnation=? AND incarnation<>'' AND disabled=0)", account).Scan(&allowed); err != nil {
			return err
		}
		if !allowed {
			return ErrCrewNotFound
		}
		if err := checkCrewWriteBinding(ctx, tx, account); err != nil {
			return err
		}
		return run(tx)
	})
}

type CrewProject struct {
	ProjectKey string   `json:"project_key"`
	Machines   []string `json:"machines"`
}

type CrewAgent struct {
	ID              string          `json:"id"`
	Account         string          `json:"-"`
	CreatedAt       int64           `json:"created_at"`
	Name            string          `json:"name"`
	Seed            string          `json:"seed"`
	Traits          json.RawMessage `json:"traits"`
	Harness         string          `json:"harness"`
	Model           string          `json:"model"`
	Instructions    string          `json:"instructions"`
	Job             string          `json:"job"`
	Handles         []string        `json:"handles"`
	HandsOff        string          `json:"hands_off"`
	DoneWhen        string          `json:"done_when"`
	Builds          string          `json:"builds"`
	BuildsMax       int             `json:"builds_max"`
	Projects        []CrewProject   `json:"projects"` // legacy allowlist; empty means every eligible project
	ExcludeProjects []string        `json:"exclude_projects"`
	ExcludeMachines []string        `json:"exclude_machines"`
	Connectors      []string        `json:"connectors"`
	Rev             int64           `json:"rev"`
	RetiredAt       int64           `json:"retired_at"`
}

// Use the canonical SQL identity fields when decoding a replicated spec.
func scanCrewAgent(row crewScanner) (CrewAgent, error) {
	var a CrewAgent
	var id, account string
	var created int64
	err := scanCrewJSON(row, &a, &id, &account, &created)
	a.ID, a.Account, a.CreatedAt = id, account, created
	return a, err
}

const crewAgents = "SELECT id,account,created_at,spec FROM crew_agents WHERE account=?" + crewAccount

func (s *Store) CrewAgents(ctx context.Context, account string) ([]CrewAgent, error) {
	return crewList(ctx, s.Reader, scanCrewAgent, crewAgents+" ORDER BY created_at,id", account)
}

func (s *Store) CrewAgent(ctx context.Context, account, id string) (CrewAgent, error) {
	return scanCrewAgent(s.Reader.QueryRowContext(ctx, crewAgents+" AND id=?", account, id))
}

func (s *Store) SaveCrewAgent(ctx context.Context, account string, a CrewAgent) (CrewAgent, error) {
	if strings.TrimSpace(a.Name) == "" || a.BuildsMax < 0 || len(a.Connectors) > 64 {
		return CrewAgent{}, ErrCrewInvalid
	}
	if a.Builds == "" {
		a.Builds = "ask"
	}
	if a.Builds != "never" && a.Builds != "ask" && a.Builds != "auto" {
		return CrewAgent{}, ErrCrewInvalid
	}
	a.Connectors = append([]string{}, a.Connectors...)
	slices.Sort(a.Connectors)
	a.Connectors = slices.Compact(a.Connectors)
	if a.Handles == nil {
		a.Handles = []string{}
	}
	if a.Projects == nil {
		a.Projects = []CrewProject{}
	}
	if len(a.ExcludeProjects) > 256 || len(a.ExcludeMachines) > 256 {
		return CrewAgent{}, ErrCrewInvalid
	}
	a.ExcludeProjects, a.ExcludeMachines = append([]string{}, a.ExcludeProjects...), append([]string{}, a.ExcludeMachines...)
	err := s.crewWrite(ctx, account, func(tx *sql.Tx) error {
		a.Account = account
		if a.ID == "" {
			if a.Rev != 0 || a.RetiredAt != 0 {
				return ErrCrewInvalid
			}
			if err := validateCrewConnectors(ctx, tx, account, a.Connectors, nil); err != nil {
				return err
			}
			a.ID, a.CreatedAt, a.Rev = rand.Text(), time.Now().UnixMilli(), 1
			return crewJSON(ctx, tx, a, "INSERT INTO crew_agents(spec,id,account,created_at) VALUES(?,?,?,?)", a.ID, account, a.CreatedAt)
		}
		old, err := scanCrewAgent(tx.QueryRowContext(ctx, crewAgents+" AND id=?", account, a.ID))
		if err != nil {
			return err
		}
		if old.Rev != a.Rev || old.RetiredAt != 0 {
			return ErrCrewConflict
		}
		if err := validateCrewConnectors(ctx, tx, account, a.Connectors, old.Connectors); err != nil {
			return err
		}
		a.CreatedAt, a.RetiredAt = old.CreatedAt, 0
		return updateCrewAgent(ctx, tx, &a)
	})
	return a, err
}

// Removed connections may stay in a saved spec until the owner clears them.
func validateCrewConnectors(ctx context.Context, tx *sql.Tx, account string, ids, existing []string) error {
	for _, id := range ids {
		if slices.Contains(existing, id) {
			continue
		}
		var found int
		err := tx.QueryRowContext(ctx, "SELECT 1 FROM mcp_credentials JOIN users ON users.email=mcp_credentials.account WHERE users.incarnation=? AND mcp_credentials.id=? AND kind IN ('header','oauth') AND match<>''", account, id).Scan(&found)
		if errors.Is(err, sql.ErrNoRows) {
			return ErrCrewInvalid
		}
		if err != nil {
			return fmt.Errorf("validate crew MCP connection: %w", err)
		}
	}
	return nil
}

func updateCrewAgent(ctx context.Context, tx *sql.Tx, a *CrewAgent) error {
	a.Rev++
	return crewJSON(ctx, tx, a, "UPDATE crew_agents SET spec=? WHERE account=? AND id=?", a.Account, a.ID)
}

// UpdateCrewCharter commits an owner-triggered edit and its notice together.
func (s *Store) UpdateCrewCharter(ctx context.Context, b crew.Binding, edit func(*CrewAgent) (json.RawMessage, error)) (a CrewAgent, changed bool, err error) {
	err = s.crewWrite(WithCrewBinding(ctx, b), b.AccountID, func(tx *sql.Tx) error {
		turn, err := scanCrewTurn(tx.QueryRowContext(ctx, crewTurns+" AND id=?", b.AccountID, b.TurnID))
		if err != nil {
			return err
		}
		trigger, err := scanCrewItem(tx.QueryRowContext(ctx, crewItems+" AND seq=?", b.AccountID, b.ThreadID, turn.TriggerSeq))
		if err != nil {
			return err
		}
		if trigger.AuthorKind != "owner" {
			return crew.ErrCharterOwnerTrigger
		}
		a, err = scanCrewAgent(tx.QueryRowContext(ctx, crewAgents+" AND id=?", b.AccountID, b.AgentID))
		if err != nil {
			return err
		}
		body, err := edit(&a)
		if err != nil || body == nil {
			return err
		}
		if err := updateCrewAgent(ctx, tx, &a); err != nil {
			return err
		}
		_, _, err = appendCrewItem(ctx, tx, b.AccountID, CrewItem{
			ThreadID: b.ThreadID, AuthorKind: "agent", AuthorID: b.AgentID, Kind: "notice",
			Body: body, ReplyTo: trigger.Seq, OpID: crew.CharterNoticePrefix + rand.Text(),
		})
		changed = err == nil
		return err
	})
	return a, changed && err == nil, err
}

func (s *Store) RetireCrewAgent(ctx context.Context, account, id string, rev int64) error {
	return s.crewWrite(ctx, account, func(tx *sql.Tx) error {
		a, err := scanCrewAgent(tx.QueryRowContext(ctx, crewAgents+" AND id=?", account, id))
		if err != nil {
			return err
		}
		if rev != a.Rev {
			return ErrCrewConflict
		}
		if a.RetiredAt != 0 {
			return nil
		}
		a.RetiredAt = time.Now().UnixMilli()
		return updateCrewAgent(ctx, tx, &a)
	})
}

type CrewThread struct {
	NodeID         string `json:"-"`
	ID             string `json:"id"`
	Account        string `json:"-"`
	CreatedAt      int64  `json:"created_at"`
	Title          string `json:"title"`
	Lead           string `json:"lead"`
	ProjectKey     string `json:"project_key"`
	Harness        string `json:"harness,omitempty"`
	Model          string `json:"model,omitempty"`
	ArchivedAt     int64  `json:"archived_at"`
	Summary        string `json:"summary"`
	SummaryThrough int64  `json:"summary_through"`
	Rev            int64  `json:"rev"`
}

type CrewMember struct {
	ThreadID  string `json:"thread_id"`
	AgentID   string `json:"agent_id"`
	Active    bool   `json:"active"`
	JoinedSeq int64  `json:"joined_seq"`
	Rev       int64  `json:"rev"`
}

const crewThreads = "SELECT id,account,created_at,node_id,spec FROM crew_threads WHERE account=?" + crewAccount
const crewMembers = "SELECT thread_id,agent_id,spec FROM crew_members WHERE account=? AND thread_id=?" + crewAccount

func scanCrewThread(row crewScanner) (CrewThread, error) {
	var t CrewThread
	var id, account string
	var created int64
	err := scanCrewJSON(row, &t, &id, &account, &created, &t.NodeID)
	t.ID, t.Account, t.CreatedAt = id, account, created
	return t, err
}

func scanCrewMember(row crewScanner) (CrewMember, error) {
	var m CrewMember
	var thread, agent string
	err := scanCrewJSON(row, &m, &thread, &agent)
	m.ThreadID, m.AgentID = thread, agent
	return m, err
}

func (s *Store) CrewThreads(ctx context.Context, account string) ([]CrewThread, error) {
	return crewList(ctx, s.Reader, scanCrewThread, crewThreads+" ORDER BY created_at DESC,id", account)
}

func (s *Store) CrewThread(ctx context.Context, account, id string) (CrewThread, error) {
	return scanCrewThread(s.Reader.QueryRowContext(ctx, crewThreads+" AND id=?", account, id))
}

// A newly created thread stays on its creator. Only a legacy adoption can
// compete with another first adoption, and only the origin can bind its site ID.
func (r *Replicator) authorizeCrewThreadOwner(ctx context.Context, tx *sql.Tx, c receivedChange) (bool, string, error) {
	if c.value != c.Node {
		return false, "thread owner must be its claiming node", nil
	}
	const conflict = "thread owner conflicts with its recorded owner"
	if driver, native := r.s.DB.Driver().(dbConnector); native && driver.lib.typedCrewThreadOwner && ctx.Value(dbApplyKey{}) == true {
		result, err := tx.ExecContext(withDBOp(ctx, dbReadCrewThreadOwner), "", c.keys[0], c.PK, c.Node, c.SiteID, c.Op, c.OwnerHLC)
		if err != nil {
			return false, "", err
		}
		allowed, err := result.RowsAffected()
		if err != nil || allowed == 1 {
			return allowed == 1, "", err
		}
		return false, conflict, nil
	}
	var owner string
	err := tx.QueryRowContext(ctx, "SELECT node_id FROM crew_threads WHERE id=?", c.keys[0]).Scan(&owner)
	if errors.Is(err, sql.ErrNoRows) || err == nil && (owner == "" || owner == c.Node || owner == "site:"+hex.EncodeToString(c.SiteID)) {
		return true, "", nil
	}
	if err != nil {
		return false, "", err
	}
	if c.Op == "update" && c.OwnerHLC == 0 {
		var competingAdoptions bool
		err := tx.QueryRowContext(ctx, `SELECT EXISTS(SELECT 1 FROM sync_log WHERE "table"='crew_threads' AND pk=?
   AND "column"='node_id' AND value=? AND op='update' AND owner_hlc=0)`, c.PK, owner).Scan(&competingAdoptions)
		if err != nil || competingAdoptions {
			return competingAdoptions, "", err
		}
	}
	return false, conflict, nil
}

// crewWritableThread checks the owner inside the write transaction. Explicit
// thread writes can claim a legacy row; background work requires a prior claim.
func crewWritableThread(ctx context.Context, tx *sql.Tx, account, id string, adopt bool) (CrewThread, error) {
	t, err := scanCrewThread(tx.QueryRowContext(ctx, crewThreads+" AND id=?", account, id))
	if err != nil {
		return t, err
	}
	var local string
	if err := tx.QueryRowContext(ctx, "SELECT "+LocalNodeSQL).Scan(&local); err != nil {
		return t, err
	}
	if t.NodeID == "" && adopt {
		if _, err := tx.ExecContext(ctx, "UPDATE crew_threads SET node_id=? WHERE id=? AND node_id=''", local, id); err != nil {
			return t, err
		}
		t.NodeID = local
	}
	if t.NodeID != local {
		return t, ErrCrewThreadOffline
	}
	return t, nil
}

func (s *Store) CrewMembers(ctx context.Context, account, thread string) ([]CrewMember, error) {
	return crewList(ctx, s.Reader, scanCrewMember, crewMembers+" ORDER BY agent_id", account, thread)
}

// SaveCrewThread replaces the active membership when members is non-nil.
// A nil membership on update preserves the existing roster.
func (s *Store) SaveCrewThread(ctx context.Context, account string, t CrewThread, members []string) (CrewThread, error) {
	err := s.crewWrite(ctx, account, func(tx *sql.Tx) error {
		t.Account = account
		creating := t.ID == ""
		if creating {
			if t.Rev != 0 || len(members) == 0 {
				return ErrCrewInvalid
			}
			t.ID, t.CreatedAt = rand.Text(), time.Now().UnixMilli()
		} else {
			old, err := crewWritableThread(ctx, tx, account, t.ID, true)
			if err != nil {
				return err
			}
			if old.Rev != t.Rev {
				return ErrCrewConflict
			}
			t.CreatedAt, t.NodeID = old.CreatedAt, old.NodeID
		}
		current, err := crewList(ctx, tx, scanCrewMember, crewMembers, account, t.ID)
		if err != nil {
			return err
		}
		if members == nil {
			for _, m := range current {
				if m.Active {
					members = append(members, m.AgentID)
				}
			}
		}
		if t.Lead == "" && len(members) > 0 {
			t.Lead = members[0]
		}
		if !slices.Contains(members, t.Lead) {
			return ErrCrewInvalid
		}
		roster := make(map[string]CrewMember, len(current))
		for _, m := range current {
			roster[m.AgentID] = m
		}
		var high int64
		if err := tx.QueryRowContext(ctx, "SELECT coalesce(max(seq),0) FROM crew_items WHERE thread_id=? AND account=?", t.ID, account).Scan(&high); err != nil {
			return err
		}
		if t.SummaryThrough < 0 || t.SummaryThrough > high {
			return ErrCrewInvalid
		}
		for _, id := range members {
			if roster[id].Active {
				continue
			}
			a, err := scanCrewAgent(tx.QueryRowContext(ctx, crewAgents+" AND id=?", account, id))
			if err != nil {
				return err
			}
			if a.RetiredAt != 0 {
				return ErrCrewConflict
			}
			m := CrewMember{ThreadID: t.ID, AgentID: id, Active: true, JoinedSeq: high + 1, Rev: roster[id].Rev + 1}
			if err := crewJSON(ctx, tx, m, "INSERT INTO crew_members(spec,account,thread_id,agent_id) VALUES(?,?,?,?) ON CONFLICT(thread_id,agent_id) DO UPDATE SET spec=excluded.spec", account, t.ID, id); err != nil {
				return err
			}
			roster[id] = m
		}
		for _, m := range current {
			if m.Active && !slices.Contains(members, m.AgentID) {
				m.Active = false
				m.Rev++
				if err := crewJSON(ctx, tx, m, "UPDATE crew_members SET spec=? WHERE account=? AND thread_id=? AND agent_id=?", account, t.ID, m.AgentID); err != nil {
					return err
				}
			}
		}
		t.Rev++
		if creating {
			if err := tx.QueryRowContext(ctx, "SELECT "+LocalNodeSQL).Scan(&t.NodeID); err != nil {
				return err
			}
			return crewJSON(ctx, tx, t, "INSERT INTO crew_threads(spec,id,account,created_at,node_id) VALUES(?,?,?,?,?)", t.ID, account, t.CreatedAt, t.NodeID)
		}
		return crewJSON(ctx, tx, t, "UPDATE crew_threads SET spec=? WHERE account=? AND id=?", account, t.ID)
	})
	return t, err
}

func crewActiveMember(ctx context.Context, tx *sql.Tx, account, thread, agent string) (CrewAgent, error) {
	m, err := scanCrewMember(tx.QueryRowContext(ctx, crewMembers+" AND agent_id=?", account, thread, agent))
	if err != nil {
		return CrewAgent{}, err
	}
	if !m.Active {
		return CrewAgent{}, ErrCrewNotFound
	}
	a, err := scanCrewAgent(tx.QueryRowContext(ctx, crewAgents+" AND id=?", account, agent))
	if err == nil && a.RetiredAt != 0 {
		err = ErrCrewNotFound
	}
	return a, err
}

func crewInvalid(field string) error { return fmt.Errorf("%w: %s", ErrCrewInvalid, field) }
