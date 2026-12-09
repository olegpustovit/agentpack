package gateway

import (
	"context"
	"database/sql"
	"errors"
	"net/http"
	"path/filepath"
	"regexp"
	"slices"
	"strconv"
	"strings"
	"time"

	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/session"
)

// Liveness follows recent HTTP responses from the peer.
func (g *Gateway) nodeContact(node, local string) (bool, time.Time) {
	if node == local {
		return true, time.Time{}
	}
	value, ok := g.replicaStatus.Load(node)
	if !ok {
		return false, time.Time{}
	}
	contact := value.(replicaContact)
	lastSync := contact.LastSuccess
	if lastSync.IsZero() && contact.Reachable && contact.Error == "" {
		lastSync = contact.At
	}
	return contact.Reachable && time.Since(contact.At) < 90*time.Second, lastSync
}

func (g *Gateway) Sessions(ctx context.Context, node string, recentOnly bool) ([]session.SessionInfo, error) {
	return g.listSessions(ctx, node, "", recentOnly)
}

// Older session rows record the main folder as the definition root of an Agentpack worktree.
var historyWorktreePath = regexp.MustCompile(`[\\/]worktrees[\\/][0-9a-f]{16}[\\/][^\\/]+`)

func (g *Gateway) listSessions(ctx context.Context, node, directory string, recentOnly bool) ([]session.SessionInfo, error) {
	local, err := g.store.NodeID(ctx)
	if err != nil {
		return nil, err
	}
	scope := buildListFilter + sessionVisibilityFilter
	args := []any{sessionAccount(ctx)}
	if directory != "" && node == "" {
		node = local
	}
	if node != "" {
		scope += " AND node_id=?"
		args = append(args, node)
	}
	where := "hidden=0 AND (transport<>'shell' OR parent_id='')" + scope
	query := "SELECT " + session.SessionColumns + " FROM sessions"
	if recentOnly {
		// Live descendants are already in recent. UNION visits each ID once, even in a creator cycle.
		// Force creator lookups so a node filter cannot scan that node's history on every step.
		ended := "hidden=0 AND ended_at>0 AND transport='acp'" + scope
		query = `WITH RECURSIVE recent(id) AS (
			SELECT id FROM sessions WHERE ` + where + ` AND ended_at=0
			UNION ALL
			SELECT id FROM (SELECT id FROM sessions WHERE ` + ended + ` ORDER BY last_used DESC,id DESC LIMIT 100)
		), listed(session_id) AS (
			SELECT id FROM recent
			UNION
			SELECT id FROM listed CROSS JOIN sessions INDEXED BY sessions_list_ended_parent ON parent_id=listed.session_id
			WHERE parent_id<>'' AND ` + ended + `
			UNION
			SELECT id FROM listed CROSS JOIN sessions INDEXED BY sessions_list_ended_origin ON origin_id=listed.session_id
			WHERE parent_id='' AND origin_id<>'' AND ` + ended + `
		) ` + query + " WHERE id IN (SELECT session_id FROM listed)"
		args = slices.Concat(args, args, args, args)
	} else {
		query += " WHERE " + where + " AND (ended_at=0 OR transport='acp')"
	}
	if directory != "" {
		query += " AND parent_id='' AND (directory=? OR worktree_of=? OR (worktree_of='' AND definition_root=?))"
		args = append(args, directory, directory, directory)
	}
	entries, err := session.QuerySessions(ctx, g.store.Reader, query+" ORDER BY last_used DESC,id DESC", args...)
	if err != nil {
		return nil, err
	}
	if directory != "" {
		entries = slices.DeleteFunc(entries, func(info session.SessionInfo) bool {
			return info.Directory != directory && info.WorktreeOf != directory && !historyWorktreePath.MatchString(info.Directory)
		})
	}
	localEntries := slices.DeleteFunc(slices.Clone(entries), func(info session.SessionInfo) bool {
		return info.NodeID != local || info.Transport == "acp" || !info.EndedAt.IsZero()
	})
	states := network.WorkerStates(ctx, g.options.Home, localEntries)
	for i := range entries {
		info := &entries[i]
		if info.NodeID == local && info.Transport != "acp" {
			if terminal, ok := states[info.ID]; ok {
				info.State = terminal
			} else {
				info.State.Running = false
			}
		}
		*info = g.listedSession(*info, local)
	}
	return entries, nil
}

func (g *Gateway) listedSession(info session.SessionInfo, local string) session.SessionInfo {
	info.Reachable, info.LastSync = g.nodeContact(info.NodeID, local)
	if !info.EndedAt.IsZero() {
		info.State.Running, info.State.Restarting = false, false
	}
	return publicSession(info)
}

type sessionHistoryPage struct {
	Sessions []session.SessionInfo `json:"sessions"`
	Next     string                `json:"next"`
}

const buildListFilter = " AND coalesce(json_extract(nullif(crew_link,''),'$.turn_chat'),0)=0"

const sessionHistorySelect = "SELECT " + session.SessionColumns + " FROM sessions WHERE hidden=0 AND transport='acp' AND parent_id=''" + buildListFilter
const sessionHistoryBefore = " AND (last_used,id)<(?,?)"
const sessionHistoryOrder = " ORDER BY last_used DESC,id DESC LIMIT ?"

func (g *Gateway) serveSessionHistory(w http.ResponseWriter, r *http.Request) {
	params := r.URL.Query()
	limit := 100
	if raw := params.Get("limit"); raw != "" {
		n, err := strconv.Atoi(raw)
		if err != nil || n < 1 {
			http.Error(w, "limit must be a positive integer", http.StatusBadRequest)
			return
		}
		limit = min(n, 200)
	}
	query := sessionHistorySelect + sessionVisibilityFilter
	args := []any{sessionAccount(r.Context())}
	if before := params.Get("before"); before != "" {
		stamp, id, ok := strings.Cut(before, ":")
		lastUsed, err := strconv.ParseInt(stamp, 10, 64)
		if !ok || err != nil || id == "" {
			http.Error(w, "invalid history cursor", http.StatusBadRequest)
			return
		}
		query += sessionHistoryBefore
		args = append(args, lastUsed, id)
	}

	ctx := r.Context()
	local, err := g.store.NodeID(ctx)
	if err != nil {
		meshReadError(w, r, err)
		return
	}
	entries, err := session.QuerySessions(ctx, g.store.Reader, query+sessionHistoryOrder, append(args, limit+1)...)
	if err != nil {
		meshReadError(w, r, err)
		return
	}
	page := sessionHistoryPage{Sessions: entries}
	if len(entries) > limit {
		page.Sessions = entries[:limit]
		last := entries[limit-1]
		page.Next = strconv.FormatInt(session.SessionTimestamp(last.LastUsed), 10) + ":" + last.ID
	}
	for i, info := range page.Sessions {
		info.ResumePending = g.ResumePending(info.ID)
		page.Sessions[i] = g.listedSession(info, local)
	}
	network.WriteJSON(w, page)
}

func isSessionHistory(r *http.Request) bool {
	return r.URL.Path == "/api/sessions" && r.URL.Query().Get("history") == "1"
}

// An older chat can fall out of the recent list while staying available in its project's history.
func (g *Gateway) serveSessions(w http.ResponseWriter, r *http.Request) {
	query := r.URL.Query()
	if isSessionHistory(r) {
		g.serveSessionHistory(w, r)
		return
	}
	directory := query.Get("directory")
	value, err := g.listSessions(r.Context(), query.Get("node"), directory, directory == "")
	if err != nil {
		meshReadError(w, r, err)
		return
	}
	for i := range value {
		value[i].ResumePending = g.ResumePending(value[i].ID)
	}
	network.WriteJSON(w, value)
}

func (g *Gateway) serveSessionRow(w http.ResponseWriter, r *http.Request) {
	ctx := r.Context()
	node := r.URL.Query().Get("node")
	local, err := g.nodeID(ctx)
	if err != nil {
		meshReadError(w, r, err)
		return
	}
	info, err := session.ScanSession(g.store.Reader.QueryRowContext(ctx, "SELECT "+session.SessionColumns+" FROM sessions WHERE id=? AND hidden=0", r.PathValue("id")))
	if errors.Is(err, sql.ErrNoRows) {
		// A newly started chat may be visible on its owner before the row arrives here.
		if node != "" && node != local {
			w.Header().Del("Cache-Control")
			g.tailnet.Proxy(w, r, g.store, g, node)
			return
		}
		http.Error(w, "session not found", http.StatusNotFound)
		return
	}
	if err != nil {
		meshReadError(w, r, err)
		return
	}
	if !readableSession(w, r, info) {
		return
	}
	if node != "" && node != info.NodeID {
		http.Error(w, "session belongs to another node", http.StatusBadRequest)
		return
	}
	info.ResumePending = g.ResumePending(info.ID)
	network.WriteJSON(w, g.listedSession(info, local))
}

func (g *Gateway) meshRecent(ctx context.Context, node string) ([]network.RecentFolder, error) {
	local, err := g.store.NodeID(ctx)
	if err != nil {
		return nil, err
	}
	filter := sessionVisibilityFilter
	args := []any{sessionAccount(ctx)}
	if node != "" {
		filter += " AND node_id=?"
		args = append(args, node)
	}
	entries, err := session.QuerySessions(ctx, g.store.Reader, `SELECT `+session.SessionColumns+` FROM (
 SELECT *,row_number() OVER (PARTITION BY node_id,directory,harness,mode ORDER BY last_used DESC,id DESC) AS rank
 FROM sessions WHERE hidden=0 AND transport<>'shell' AND directory<>''`+filter+`) WHERE rank=1 ORDER BY last_used DESC,id DESC LIMIT 100`, args...)
	if err != nil {
		return nil, err
	}
	folders := make([]network.RecentFolder, 0, len(entries))
	for _, info := range entries {
		info.ID = ""
		info.State = session.TerminalState{}
		info.Reachable, info.LastSync = g.nodeContact(info.NodeID, local)
		folder := network.RecentFolder{SessionInfo: publicSession(info)}
		if info.NodeID != local {
			folder.Available = info.Reachable
			if !info.Reachable {
				folder.UnavailableReason = "Machine is offline"
			}
		} else {
			folder.CheckAvailability(false)
		}
		folders = append(folders, folder)
	}
	return folders, nil
}

func meshListRoute(path string) bool {
	return path == "/api/sessions" || path == "/api/recent" || path == "/api/limits" || path == "/api/agent-sessions"
}

// routeMeshRequest resolves a session route's row once and keeps it in the request context, then
// routes mutations and live streams to the owning node; replicated reads stay on this gateway.
func (g *Gateway) routeMeshRequest(w http.ResponseWriter, r *http.Request) (*http.Request, bool, error) {
	node := r.URL.Query().Get("node")
	info, err := session.StoredSession(r.Context(), g.store.Reader, r.PathValue("id"))
	if errors.Is(err, session.ErrSessionNotFound) {
		// Render here even before the peer's session row replicates. Peers serve raw bytes.
		if r.Pattern == "GET /api/sessions/{id}/blobs/{sha}" && wantsRichHTML(r) {
			g.serveBlob(w, r)
			return r, true, nil
		}
		return r, false, nil
	}
	if err != nil {
		return r, false, err
	}
	actor, _ := session.ActorFrom(r.Context())
	internalBlobCheck := r.Pattern == "GET /api/sessions/{id}/blobs/{sha}/held" && callerOf(r.Context()) == callerPeer && !actor.HasAccount()
	if !internalBlobCheck && !readableSession(w, r, info) {
		return r, true, nil
	}
	r = r.WithContext(context.WithValue(r.Context(), sessionRowKey{}, info))
	if !info.ArchivedAt.IsZero() && r.Method != http.MethodGet && r.Method != http.MethodHead {
		http.Error(w, "archived", http.StatusConflict)
		return r, true, nil
	}
	history := r.Pattern == "GET /api/sessions/{id}/conversation"
	if r.Pattern == "GET /api/sessions/{id}/blobs/{sha}" {
		g.serveBlob(w, r)
		return r, true, nil
	}
	if r.Pattern == "GET /api/sessions/{id}/blobs/{sha}/held" {
		return r, false, nil
	}
	if node != "" && node != info.NodeID {
		http.Error(w, "session belongs to another node", http.StatusBadRequest)
		return r, true, nil
	}
	if history && (!info.ArchivedAt.IsZero() || !network.IsConversationStream(r)) {
		g.serveStoredSessionConversation(w, r, info, false)
		return r, true, nil
	}
	local, err := g.nodeID(r.Context())
	if err != nil {
		return r, false, err
	}
	localPatch := r.Pattern == "PATCH /api/sessions/{id}"
	if node != "" && (info.NodeID == local || localPatch) {
		query := r.URL.Query()
		query.Del("node")
		r.URL.RawQuery = query.Encode()
	}
	if info.NodeID == local {
		if history {
			g.serveStoredSessionConversation(w, r, info, true)
			return r, true, nil
		}
		return r, false, nil
	}
	if localPatch {
		return r, false, nil
	}
	// Replication can be stale during a restart. The peer proxy checks live reachability.
	g.tailnet.Proxy(w, r, g.store, g, info.NodeID)
	return r, true, nil
}

func (g *Gateway) meshAgentSessions(ctx context.Context, node, directory, harness string) ([]network.AgentSession, error) {
	entries, err := g.Sessions(ctx, node, false)
	if err != nil {
		return nil, err
	}
	result := []network.AgentSession{}
	seen := map[string]bool{}
	for _, info := range entries {
		key := info.NodeID + "\x00" + info.AgentSessionID
		if !info.ArchivedAt.IsZero() || info.AgentSessionID == "" || seen[key] || directory != "" && filepath.Clean(info.Directory) != filepath.Clean(directory) || harness != "" && info.Harness != harness {
			continue
		}
		seen[key] = true
		result = append(result, network.AgentSession{ID: info.AgentSessionID, Title: info.Name, Cwd: info.Directory, NodeID: info.NodeID, Reachable: info.Reachable})
	}
	return result, nil
}

func meshReadError(w http.ResponseWriter, r *http.Request, err error) {
	if event := obs.From(r.Context()); event != nil {
		event.Fail(err)
	}
	http.Error(w, "replicated state unavailable", http.StatusInternalServerError)
}

const sessionVisibilityFilter = " AND " + session.VisibleSessionSQL

func sessionAccount(ctx context.Context) string {
	actor, _ := session.ActorFrom(ctx)
	if actor.HasAccount() {
		return actor.Incarnation
	}
	return ""
}

func readableSession(w http.ResponseWriter, r *http.Request, info session.SessionInfo) bool {
	actor, _ := session.ActorFrom(r.Context())
	if !info.CanRead(actor) {
		http.Error(w, "session not found", http.StatusNotFound)
		return false
	}
	return true
}
