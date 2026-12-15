package gateway

import (
	"archive/tar"
	"bytes"
	"cmp"
	"context"
	"database/sql"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"io/fs"
	"net/http"
	"net/url"
	"os"
	"path/filepath"
	"regexp"
	"strconv"
	"strings"
	"time"

	"github.com/olegpustovit/agentpack/internal/gateway/mesh"
	"github.com/olegpustovit/agentpack/internal/native"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/paths"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state"
)

// A move hands a chat to another machine. A is the source, B the target. A stops the chat, snapshots
// its folder into refs/agentpack/moves/<id> and bundles it; B finds or clones the project, fetches
// the bundle, checks out a worktree and answers ready; A alone then writes the handover (the
// session row is written only by its owner) and parks its own copy. Moves live in memory: a restart
// of either gateway abandons them, and the clean-up deletes what they left a day later.

const (
	incomingRefPrefix  = "refs/agentpack/incoming/"
	moveTimeout        = 30 * time.Minute // A gives up on a target that never answers
	moveReceiveTimeout = 30 * time.Minute // B gives up on a move it cannot finish
	maxMoveBundle      = 4 << 30
	maxMoveIncludes    = 256 << 20
)

var (
	errMoveNotMovable  = errors.New("only an open chat of yours in a git repository can move")
	errMoveOffline     = errors.New("that machine is offline or not approved")
	errMoveBusy        = errors.New("this chat is already moving")
	errMoveNeedsUpdate = errors.New("that machine needs an update before it can receive chats")
	errMoveChanged     = errors.New("the chat changed while it moved")
	errMoveTimeout     = errors.New("the other machine did not finish in time")
)

// moveOut is the source's side of one move.
type moveOut struct {
	id, to, toName, account string
	top, folder, head       string // the repository, the chat's folder inside it (slash path), its commit
	branch, origin          string // branch is "" on a detached HEAD; origin is a clone address without credentials, or ""
	originKey               string
	bundle, directory, name string
	commits, files          int
	seq                     int64 // last_seq once the moving notice is written: the handover needs it unchanged
	timer                   *time.Timer
}

type moveOffer struct {
	ID        string `json:"id"`
	Origin    string `json:"origin,omitempty"`
	OriginKey string `json:"origin_key,omitempty"`
	Name      string `json:"name"`
	Branch    string `json:"branch,omitempty"`
	Head      string `json:"head"`
	Folder    string `json:"folder"`
}

type moveReady struct {
	Directory      string `json:"directory"`
	WorktreeOf     string `json:"worktree_of"`
	DefinitionRoot string `json:"definition_root"`
	FolderID       string `json:"folder_id"`
	Branch         string `json:"branch"`
}

var gitObject = regexp.MustCompile(`^[0-9a-f]{40,64}$`)

func (offer moveOffer) valid() error {
	folder := filepath.FromSlash(offer.Folder)
	switch {
	case !network.ValidSessionID(offer.ID), !gitObject.MatchString(offer.Head), len(offer.Branch) > 255, len(offer.Name) > 255:
		return errors.New("invalid move")
	case folder != "." && !filepath.IsLocal(folder):
		return errors.New("invalid move folder")
	case strings.HasPrefix(offer.Origin, "-") || strings.Contains(offer.Origin, "::") || len(offer.OriginKey) > 4096 || offer.OriginKey != "" && offer.Origin == "":
		return errors.New("invalid move origin")
	}
	return nil
}

func (g *Gateway) registerMoves(mux routeRegistrar) {
	mux.HandleFunc("POST /api/sessions/{id}/move", g.serveMoveSession)
	mux.HandleFunc("POST /api/mesh/moves", g.peerOnly(g.serveMoveOffer))
	mux.HandleFunc("GET /api/mesh/moves/{id}/bundle", g.peerOnly(g.serveMoveBundle))
	mux.HandleFunc("POST /api/mesh/moves/{id}/ready", g.peerOnly(g.serveMoveReady))
	mux.HandleFunc("POST /api/mesh/moves/{id}/failed", g.peerOnly(g.serveMoveFailed))
}

func (g *Gateway) serveMoveSession(w http.ResponseWriter, r *http.Request) {
	id := r.PathValue("id")
	if !g.authorizeACPWriteByID(w, r, id) {
		return
	}
	var input struct {
		To string `json:"to"`
	}
	if !network.ReadJSON(w, r, &input) {
		return
	}
	actor, ok := session.ActorFrom(r.Context())
	if !ok {
		actor = session.BrowserActor(g.auth.email(r))
	}
	account := ""
	if actor.HasAccount() {
		account = actor.User
	}
	err := g.startMove(r.Context(), id, input.To, account)
	switch {
	case err == nil:
		network.WriteJSON(w, map[string]bool{"moving": true})
	case errors.Is(err, session.ErrSessionNotFound):
		http.Error(w, "session not found", http.StatusNotFound)
	case errors.Is(err, errMoveNotMovable):
		badRequest(w, fmt.Sprint(obs.Redact(err.Error())))
	case errors.Is(err, errMoveBusy):
		http.Error(w, errMoveBusy.Error(), http.StatusConflict)
	case errors.Is(err, errMoveOffline):
		http.Error(w, errMoveOffline.Error(), http.StatusConflict)
	default:
		obs.From(r.Context()).Fail(err)
		http.Error(w, fmt.Sprint(obs.Redact(err.Error())), http.StatusBadGateway)
	}
}

// startMove runs A's side up to the offer. Anything that fails once the chat is stopped is logged
// in it as move_failed and leaves the chat on A, stopped, with nothing deleted.
func (g *Gateway) startMove(ctx context.Context, id, to, account string) error {
	st, err := g.stopForMove(ctx, id, to, account)
	if err == nil {
		err = g.bundleMove(ctx, st)
	}
	if err == nil {
		err = g.offerMove(ctx, st)
	}
	if err != nil && st != nil {
		g.dropMove(st)
		g.failMove(ctx, st, err)
	}
	return err
}

// stopForMove checks the chat can move, stops it and its helpers, and logs the moving notice. It holds
// chatLifecycle so a resume cannot slip in between; the row's last_seq afterwards is the handover's guard.
func (g *Gateway) stopForMove(ctx context.Context, id, to, account string) (*moveOut, error) {
	g.chatLifecycle.Lock()
	defer g.chatLifecycle.Unlock()
	info, err := session.StoredSession(ctx, g.store.Reader, id)
	if err != nil {
		return nil, err
	}
	local, err := g.nodeID(ctx)
	if err != nil {
		return nil, err
	}
	if info.NodeID != local || info.Transport != "acp" || info.ParentID != "" || !info.ArchivedAt.IsZero() || !info.ClosedAt.IsZero() || info.Directory == "" || account == "" || !gitAvailable() {
		return nil, errMoveNotMovable
	}
	if to == local || !g.MeshPeer(to) {
		return nil, errMoveOffline
	}
	if _, err := g.moveEndpoint(ctx, to); err != nil {
		return nil, errMoveOffline
	}
	top, rel, err := worktreeLocation(ctx, info.Directory)
	if err != nil {
		return nil, fmt.Errorf("%w (%v)", errMoveNotMovable, err)
	}
	st := &moveOut{id: id, to: to, toName: g.nodeLabel(ctx, to), account: account, top: top, directory: info.Directory, folder: filepath.ToSlash(rel)}
	if _, busy := g.moveOut.LoadOrStore(id, st); busy {
		return nil, errMoveBusy
	}
	stopped := false
	defer func() {
		if !stopped {
			g.moveOut.Delete(id)
		}
	}()
	helpers, err := session.QuerySessions(ctx, g.store.Reader, "SELECT "+session.SessionColumns+` FROM sessions
		WHERE node_id=`+state.LocalNodeSQL+` AND ended_at=0 AND (parent_id=?1 OR parent_id IN (SELECT id FROM sessions WHERE parent_id=?1))`, id)
	if err != nil {
		return nil, err
	}
	for _, row := range append([]session.SessionInfo{info}, helpers...) {
		if row, err = g.stopAndWait(ctx, row); err != nil {
			return nil, err
		}
		if row.EndedAt.IsZero() {
			return nil, errors.New("the agent did not stop in time")
		}
	}
	err = state.Transaction(ctx, g.store.DB, func(tx *sql.Tx) error {
		notice := map[string]any{"code": "moving", "severity": "info", "title": "Moving to " + st.toName + "…"}
		if err := network.RecordConversationStopTx(ctx, tx, id, notice); err != nil {
			return err
		}
		return tx.QueryRowContext(ctx, "SELECT last_seq FROM sessions WHERE id=?", id).Scan(&st.seq)
	})
	if err != nil {
		return nil, err
	}
	stopped = true
	background := context.WithoutCancel(ctx)
	st.timer = time.AfterFunc(moveTimeout, func() {
		if g.dropMove(st) {
			g.failMove(background, st, errMoveTimeout)
		}
	})
	return st, nil
}

// bundleMove snapshots the chat's folder, points refs/agentpack/moves/<id> at it and bundles the
// branch, the snapshot and the commits B cannot get from origin. A main-folder chat keeps its changes.
func (g *Gateway) bundleMove(ctx context.Context, st *moveOut) error {
	ctx, event := obs.Start(ctx, "gateway", "session_move_bundle")
	defer event.End()
	event.Set("session_id", st.id)
	err := func() error {
		status, err := readStatus(ctx, st.top)
		if err != nil {
			return err
		}
		st.branch, st.head = status.Branch, status.Head
		if st.head == "" {
			// Git bundles and linked worktrees need a commit. Keep the empty base off the source branch.
			tree, err := network.GitLine(ctx, st.top, "mktree")
			if err != nil {
				return err
			}
			st.head, err = network.GitLine(ctx, st.top, "commit-tree", tree, "-m", "Empty base for agentpack move")
			if err != nil {
				return err
			}
		}
		// A worktree is named for its slug; the project is named for the repository's own folder.
		st.name = filepath.Base(st.top)
		if common, err := network.GitLine(ctx, st.top, "rev-parse", "--path-format=absolute", "--git-common-dir"); err == nil && filepath.Base(common) == ".git" {
			st.name = filepath.Base(filepath.Dir(common))
		}
		snap, err := snapshotChanges(ctx, st.top, status, st.head)
		if err != nil {
			return err
		}
		if snap == "" && status.Head == "" {
			snap = st.head
		} else if snap == "" {
			// A clean checkout gets a snapshot too: the ref the move is known by, and its age for the sweep.
			if snap, err = network.GitLine(ctx, st.top, "commit-tree", st.head+"^{tree}", "-p", st.head, "-m", "agentpack "+st.branch); err != nil {
				return err
			}
		}
		ref := moveRefPrefix + st.id
		if _, err := network.RunGit(ctx, network.GitTimeout, st.top, "update-ref", ref, snap); err != nil {
			return err
		}
		remote, _ := network.GitLine(ctx, st.top, "remote", "get-url", "origin")
		st.origin = cloneURL(remote)
		st.originKey = network.ResolveProjectOrigin(ctx, st.origin)
		base := ""
		if st.origin != "" && status.Head != "" {
			base = originBase(ctx, st.top, status.Head)
		}
		st.commits, st.files = moveCounts(ctx, st.top, base, status.Head, snap)
		dir := filepath.Join(g.options.Home, "moves")
		if err := os.MkdirAll(dir, 0o700); err != nil {
			return err
		}
		st.bundle = filepath.Join(dir, st.id+".bundle")
		_ = os.Remove(st.bundle)
		args := []string{"bundle", "create", st.bundle, ref}
		if base != "" { // thin: B has what origin has
			args = append(args, "^"+base)
		}
		_, err = network.RunGit(ctx, gitSlowTimeout, st.top, args...)
		return err
	}()
	event.Fail(err)
	return err
}

// originBase is where the chat's history leaves origin's default branch, or "" for the whole history.
func originBase(ctx context.Context, top, head string) string {
	for _, ref := range []string{"refs/remotes/origin/HEAD", "refs/remotes/origin/main", "refs/remotes/origin/master"} {
		if oid, err := network.GitLine(ctx, top, "rev-parse", "-q", "--verify", ref); err == nil && oid != "" {
			base, _ := network.GitLine(ctx, top, "merge-base", head, oid)
			return base
		}
	}
	return ""
}

// moveCounts is what the notice reports: commits past base (all without one) and files that differ from it.
func moveCounts(ctx context.Context, top, base, head, snap string) (commits, files int) {
	rev := head
	list := []string{"ls-tree", "-r", "--name-only", snap}
	if base != "" {
		rev = base + ".." + head
		list = []string{"diff", "--name-only", base, snap}
	}
	if head != "" {
		if n, err := network.GitLine(ctx, top, "rev-list", "--count", rev); err == nil {
			commits, _ = strconv.Atoi(n)
		}
	}
	if out, err := network.GitLine(ctx, top, list...); err == nil && out != "" {
		files = strings.Count(out, "\n") + 1
	}
	return commits, files
}

func (g *Gateway) offerMove(ctx context.Context, st *moveOut) error {
	body, err := json.Marshal(moveOffer{ID: st.id, Origin: st.origin, OriginKey: st.originKey, Name: st.name, Branch: st.branch, Head: st.head, Folder: st.folder})
	if err != nil {
		return err
	}
	ctx, cancel := context.WithTimeout(ctx, time.Minute)
	defer cancel()
	response, err := g.moveCall(ctx, st.to, st.account, http.MethodPost, "/api/mesh/moves", bytes.NewReader(body))
	if err == nil {
		response.Body.Close()
	}
	return err
}

// dropMove ends the move's wait; false means another path already settled it.
func (g *Gateway) dropMove(st *moveOut) bool {
	if !g.moveOut.CompareAndDelete(st.id, st) {
		return false
	}
	st.timer.Stop()
	return true
}

// failMove logs why the move stopped and deletes what it made; the chat stays on A. The caller dropped
// the move. A chat that was started again meanwhile is left to its worker, which owns its log.
func (g *Gateway) failMove(ctx context.Context, st *moveOut, cause error) {
	ctx, event := obs.Start(ctx, "gateway", "session_move_failed")
	defer event.End()
	event.Set("session_id", st.id)
	event.Fail(cause)
	g.chatLifecycle.Lock()
	defer g.chatLifecycle.Unlock()
	err := state.Transaction(ctx, g.store.DB, func(tx *sql.Tx) error {
		var ended int64
		if err := tx.QueryRowContext(ctx, "SELECT ended_at FROM sessions WHERE id=? AND archived_at=0 AND node_id="+state.LocalNodeSQL, st.id).Scan(&ended); err != nil || ended == 0 {
			return err
		}
		return network.RecordConversationStopTx(ctx, tx, st.id, map[string]any{"code": "move_failed", "severity": "error", "title": "Couldn't move to " + st.toName,
			"description": fmt.Sprint(obs.Redact(cause.Error()))})
	})
	event.Fail(err)
	g.dropMoveFiles(ctx, st)
}

func (g *Gateway) dropMoveFiles(ctx context.Context, st *moveOut) {
	_, _ = network.RunGit(context.WithoutCancel(ctx), network.GitTimeout, st.top, "update-ref", "-d", moveRefPrefix+st.id)
	_ = os.Remove(filepath.Join(g.options.Home, "moves", st.id+".bundle"))
}

// handoverMove is the one transaction that gives the chat to B, only if nothing was added to it since
// the move began. Then A parks its own copy and deletes the bundle.
func (g *Gateway) handoverMove(ctx context.Context, st *moveOut, ready moveReady) error {
	ctx, event := obs.Start(ctx, "gateway", "session_move_handover")
	defer event.End()
	event.Set("session_id", st.id)
	if !filepath.IsAbs(ready.Directory) || !filepath.IsAbs(ready.WorktreeOf) || ready.FolderID == "" || ready.Branch == "" {
		return errors.New("the other machine's answer was incomplete")
	}
	local, err := g.nodeID(ctx)
	if err != nil {
		return err
	}
	notice := map[string]any{"code": "moved", "severity": "info", "title": "Moved from " + g.nodeLabel(ctx, local) + " to " + st.toName,
		"description": fmt.Sprintf("%s · %s · %s", ready.Branch, plural(st.commits, "commit"), plural(st.files, "changed file"))}
	g.chatLifecycle.Lock()
	err = state.Transaction(ctx, g.store.DB, func(tx *sql.Tx) error {
		var seq, ended int64
		if err := tx.QueryRowContext(ctx, "SELECT last_seq,ended_at FROM sessions WHERE id=? AND archived_at=0 AND node_id="+state.LocalNodeSQL, st.id).Scan(&seq, &ended); err != nil {
			return err
		}
		if seq != st.seq || ended == 0 {
			return errMoveChanged
		}
		if err := network.RecordConversationStopTx(ctx, tx, st.id, notice); err != nil {
			return err
		}
		// shortcut: the new agent gets the transcript (handoffContext, plus read_conversation with agentpack
		// tools), not Claude's or Codex's native session file, which would need per-agent path rewriting;
		// revisit if moved chats lose too much. Stopping parks an active goal as paused "chat stopped", so
		// the moved row arrives paused and Resume continues it on B.
		_, err := tx.ExecContext(ctx, `UPDATE sessions SET node_id=?,directory=?,worktree_of=?,definition_root=?,folder_id=?,agent_session_id='',agent_capabilities=''
			WHERE id=? AND node_id=`+state.LocalNodeSQL, st.to, ready.Directory, ready.WorktreeOf, ready.DefinitionRoot, ready.FolderID, st.id)
		return err
	})
	g.chatLifecycle.Unlock()
	if err != nil {
		if !errors.Is(err, errMoveChanged) {
			event.Fail(err)
		}
		return err
	}
	g.dropMoveFiles(ctx, st)
	// A worktree is parked, a main folder stays as it is; a busy one is left to the clean-up.
	root := st.directory
	for rel := filepath.FromSlash(st.folder); rel != "."; rel = filepath.Dir(rel) {
		root = filepath.Dir(root)
	}
	if err := g.park(ctx, root); err != nil && !errors.Is(err, errNotWorktree) && !errors.Is(err, errParkRunning) && !errors.Is(err, errParkTerminal) {
		event.Fail(err)
	}
	return nil
}

func plural(n int, word string) string {
	if n == 1 {
		return "1 " + word
	}
	return fmt.Sprintf("%d %ss", n, word)
}

func (g *Gateway) nodeLabel(ctx context.Context, id string) string {
	name, _ := g.store.Mesh().NodeName(ctx, id)
	return cmp.Or(name, id)
}

// movePeer is the enrolled mesh peer and the forwarded account behind a mesh move request.
func (g *Gateway) movePeer(w http.ResponseWriter, r *http.Request) (peer, account string, ok bool) {
	peer, _ = r.Context().Value(replicaPeerKey{}).(string)
	actor, _ := session.ActorFrom(r.Context())
	if !g.MeshPeer(peer) || !actor.Account || actor.User == "" {
		http.Error(w, "moves need mesh enrollment on both machines and a forwarded account", http.StatusForbidden)
		return "", "", false
	}
	return peer, actor.User, true
}

// ownMove is A's move for a request, which only the machine it goes to may make, for the account that began it.
func (g *Gateway) ownMove(w http.ResponseWriter, r *http.Request) (*moveOut, bool) {
	peer, account, ok := g.movePeer(w, r)
	if !ok {
		return nil, false
	}
	value, _ := g.moveOut.Load(r.PathValue("id"))
	if st, found := value.(*moveOut); found && st.to == peer && st.account == account {
		return st, true
	}
	http.Error(w, "no such move", http.StatusNotFound)
	return nil, false
}

func (g *Gateway) serveMoveBundle(w http.ResponseWriter, r *http.Request) {
	st, ok := g.ownMove(w, r)
	if !ok {
		return
	}
	query := r.URL.Query()
	if query.Get("lfs") == "1" {
		w.Header().Set("Content-Type", moveLFSContentType)
		if err := writeMoveLFS(r.Context(), st.top, st.head, moveRefPrefix+st.id, w); err != nil {
			obs.From(r.Context()).Fail(err)
			panic(http.ErrAbortHandler)
		}
		return
	}
	if query.Get("includes") == "1" {
		w.Header().Set("Content-Type", "application/x-tar")
		if err := writeMoveIncludes(r.Context(), st.top, w); err != nil {
			obs.From(r.Context()).Fail(err)
		}
		return
	}
	if query.Get("full") == "1" {
		// Pack and send concurrently. The snapshot ref pins the exact history offered to the peer.
		w.Header().Set("Content-Type", "application/octet-stream")
		if err := network.RunGitIO(r.Context(), moveReceiveTimeout, st.top, nil, nil, w, "bundle", "create", "-", moveRefPrefix+st.id); err != nil {
			obs.From(r.Context()).Fail(err)
			panic(http.ErrAbortHandler)
		}
		return
	}
	file, err := os.Open(st.bundle)
	if err != nil {
		obs.From(r.Context()).Fail(err)
		http.Error(w, "bundle unavailable", http.StatusNotFound)
		return
	}
	defer file.Close()
	w.Header().Set("Content-Type", "application/octet-stream")
	http.ServeContent(w, r, "", time.Time{}, file)
}

func (g *Gateway) serveMoveReady(w http.ResponseWriter, r *http.Request) {
	st, ok := g.ownMove(w, r)
	if !ok {
		return
	}
	var ready moveReady
	if !network.ReadJSON(w, r, &ready) {
		return
	}
	if !g.dropMove(st) {
		http.Error(w, "no such move", http.StatusNotFound)
		return
	}
	if err := g.handoverMove(r.Context(), st, ready); err != nil {
		g.failMove(r.Context(), st, err)
		if errors.Is(err, errMoveChanged) {
			http.Error(w, err.Error(), http.StatusConflict)
			return
		}
		http.Error(w, "couldn't hand the chat over", http.StatusInternalServerError)
		return
	}
	network.WriteJSON(w, map[string]bool{"moved": true})
}

func (g *Gateway) serveMoveFailed(w http.ResponseWriter, r *http.Request) {
	st, ok := g.ownMove(w, r)
	if !ok {
		return
	}
	var input struct {
		Reason string `json:"reason"`
	}
	if !network.ReadJSON(w, r, &input) {
		return
	}
	if !g.dropMove(st) {
		http.Error(w, "no such move", http.StatusNotFound)
		return
	}
	g.failMove(r.Context(), st, errors.New(cmp.Or(strings.TrimSpace(input.Reason), "the other machine could not receive the chat")))
	network.WriteJSON(w, map[string]bool{"failed": true})
}

// moveEndpoint is where a peer's gateway listens; it fails while the peer is offline or not allowed.
func (g *Gateway) moveEndpoint(ctx context.Context, node string) (*url.URL, error) {
	if g.moveTarget != nil {
		return g.moveTarget(ctx, node)
	}
	return g.tailnetTarget(ctx, node)
}

// moveCall asks a peer's gateway for a move route as account. An answer other than 2xx is an error;
// a JSON 404 is the catch-all of an older gateway without the route.
func (g *Gateway) moveCall(ctx context.Context, node, account, method, path string, body io.Reader) (*http.Response, error) {
	target, err := g.moveEndpoint(ctx, node)
	if err != nil {
		return nil, errMoveOffline
	}
	path, query, _ := strings.Cut(path, "?")
	endpoint := target.JoinPath(path)
	endpoint.RawQuery = query
	request, err := http.NewRequestWithContext(ctx, method, endpoint.String(), body)
	if err != nil {
		return nil, err
	}
	request.Header.Set("Content-Type", "application/json")
	request.Header.Set("X-Agentpack-User", account)
	request.Header.Set("traceparent", obs.TraceParent(ctx))
	client := &http.Client{Transport: mesh.MutationTransport, CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse }}
	response, err := client.Do(request)
	if err != nil {
		var urlErr *url.Error
		if errors.As(err, &urlErr) {
			err = urlErr.Err
		}
		return nil, fmt.Errorf("%w: %v", errMoveOffline, err)
	}
	if response.StatusCode < 300 {
		return response, nil
	}
	defer response.Body.Close()
	if response.StatusCode == http.StatusNotFound && strings.HasPrefix(response.Header.Get("Content-Type"), "application/json") {
		return nil, errMoveNeedsUpdate
	}
	message, _ := io.ReadAll(io.LimitReader(response.Body, 300))
	return nil, fmt.Errorf("the other machine answered %d: %s", response.StatusCode, strings.TrimSpace(string(message)))
}

func (g *Gateway) serveMoveOffer(w http.ResponseWriter, r *http.Request) {
	from, account, ok := g.movePeer(w, r)
	if !ok {
		return
	}
	var offer moveOffer
	if !network.ReadJSON(w, r, &offer) {
		return
	}
	if err := offer.valid(); err != nil {
		badRequest(w, err.Error())
		return
	}
	if !gitAvailable() {
		http.Error(w, "git is not installed on this machine", http.StatusServiceUnavailable)
		return
	}
	if _, busy := g.moveIn.LoadOrStore(offer.ID, struct{}{}); busy {
		http.Error(w, "this chat is already moving here", http.StatusConflict)
		return
	}
	if !g.beginBackground(&g.starting) {
		g.moveIn.Delete(offer.ID)
		http.Error(w, "the gateway is stopping", http.StatusServiceUnavailable)
		return
	}
	background := context.WithoutCancel(r.Context())
	obs.Go("gateway.move_in", func() {
		defer g.starting.Done()
		defer g.moveIn.Delete(offer.ID)
		g.receiveMove(background, from, account, offer)
	})
	w.WriteHeader(http.StatusAccepted)
}

// receiveMove is B's side. It answers A with ready, or with failed and the reason; either way A decides.
func (g *Gateway) receiveMove(ctx context.Context, from, account string, offer moveOffer) {
	ctx, event := obs.Start(ctx, "gateway", "session_move_receive")
	defer event.End()
	event.Set("session_id", offer.ID)
	work, cancel := context.WithTimeout(ctx, moveReceiveTimeout)
	ready, err := g.fetchMove(work, from, account, offer)
	cancel()
	path, answer := "ready", any(ready)
	if err != nil {
		event.Fail(err)
		path, answer = "failed", map[string]string{"reason": fmt.Sprint(obs.Redact(err.Error()))}
	}
	body, err := json.Marshal(answer)
	if err == nil {
		var response *http.Response
		reply, cancel := context.WithTimeout(ctx, time.Minute)
		defer cancel()
		if response, err = g.moveCall(reply, from, account, http.MethodPost, "/api/mesh/moves/"+offer.ID+"/"+path, bytes.NewReader(body)); err == nil {
			response.Body.Close()
		}
	}
	event.Fail(err)
}

// fetchMove brings the chat's work onto this machine: the project, the commits, a worktree, the files.
func (g *Gateway) fetchMove(ctx context.Context, from, account string, offer moveOffer) (moveReady, error) {
	token, err := g.moveGitHubToken(ctx, from, account, offer)
	if err != nil {
		return moveReady{}, err
	}
	top, fromBundle, err := g.moveProject(ctx, offer, token)
	if err != nil {
		return moveReady{}, err
	}
	file := filepath.Join(g.options.Home, "moves", offer.ID+".bundle")
	if err := os.MkdirAll(filepath.Dir(file), 0o700); err != nil {
		return moveReady{}, err
	}
	incoming, snapshotRef := incomingRefPrefix+offer.ID, moveRefPrefix+offer.ID
	defer func() { // the snapshot is in the worktree or the move failed: neither ref is needed again
		background := context.WithoutCancel(ctx)
		_ = os.Remove(file)
		_, _ = network.RunGit(background, network.GitTimeout, top, "update-ref", "-d", incoming)
		_, _ = network.RunGit(background, network.GitTimeout, top, "update-ref", "-d", snapshotRef)
	}()
	download := func(query string) error {
		response, err := g.moveCall(ctx, from, account, http.MethodGet, "/api/mesh/moves/"+offer.ID+"/bundle"+query, nil)
		if err != nil {
			return err
		}
		defer response.Body.Close()
		out, err := os.OpenFile(file, os.O_CREATE|os.O_TRUNC|os.O_WRONLY, 0o600)
		if err != nil {
			return err
		}
		_, err = io.Copy(out, io.LimitReader(response.Body, maxMoveBundle))
		return errors.Join(err, out.Close())
	}
	verify := func() error {
		_, err := network.RunGit(ctx, gitSlowTimeout, top, "bundle", "verify", file)
		return err
	}
	if err := download(""); err != nil {
		return moveReady{}, err
	}
	if verify() != nil {
		// Try to fill in the thin bundle's prerequisites before asking the source for the full history.
		if !fromBundle && offer.Origin != "" {
			remote, _ := network.GitLine(ctx, top, "remote", "get-url", "origin")
			_ = network.RunGitHub(ctx, gitSlowTimeout, top, token, remote, offer.Origin, "fetch", "--quiet", "origin")
		}
		if verify() != nil {
			if err := download("?full=1"); err != nil {
				return moveReady{}, err
			}
			if err := verify(); err != nil {
				return moveReady{}, err
			}
		}
	}
	if _, err := network.RunGit(ctx, gitSlowTimeout, top, "fetch", "--quiet", file, "+"+snapshotRef+":"+incoming); err != nil {
		return moveReady{}, err
	}
	snap, err := network.GitLine(ctx, top, "rev-parse", "--verify", incoming)
	if err != nil {
		return moveReady{}, err
	}
	if _, err := network.RunGit(ctx, network.GitTimeout, top, "cat-file", "-e", offer.Head+"^{commit}"); err != nil {
		return moveReady{}, err
	}
	if _, err := network.RunGit(ctx, network.GitTimeout, top, "update-ref", snapshotRef, snap); err != nil {
		return moveReady{}, err
	}
	if err := g.fetchMoveLFS(ctx, from, account, offer.ID, top, offer.Head, snap); err != nil {
		return moveReady{}, fmt.Errorf("transfer Git LFS objects: %w", err)
	}
	if fromBundle {
		// A project made from a bundle starts at the chat's commit, so it has a branch to make worktrees from.
		args := []string{"reset", "--quiet", "--hard", offer.Head}
		if offer.Origin != "" {
			args = append([]string{"-c", "remote.origin.url=" + offer.Origin}, args...)
		}
		if err := network.RunGitHub(ctx, gitSlowTimeout, top, token, offer.Origin, offer.Origin, args...); err != nil {
			return moveReady{}, err
		}
		if offer.Origin != "" {
			if _, err := network.RunGit(ctx, network.GitTimeout, top, "remote", "add", "--", "origin", offer.Origin); err != nil {
				return moveReady{}, err
			}
		}
	}
	root, branch, err := addMoveWorktree(ctx, g.workspaceFolder(ctx), top, worktreeSlug(strings.TrimPrefix(offer.Branch, "ap/")), offer.Head)
	if err != nil {
		return moveReady{}, err
	}
	if snap != offer.Head {
		if _, err := network.RunGit(ctx, gitSlowTimeout, root, "restore", "--source="+snapshotRef, "--worktree", "--", "."); err != nil {
			return moveReady{}, err
		}
	}
	// shortcut: submodules are not initialised here, as createWorktree does; upgrade when a moved chat needs them.
	if err := copyWorktreeIncludes(ctx, top, root); err != nil {
		return moveReady{}, err
	}
	if have, err := worktreeIncludeEntries(ctx, root); err == nil && len(have) == 0 {
		if err := g.fetchMoveIncludes(ctx, from, account, offer.ID, root); err != nil {
			return moveReady{}, err
		}
	}
	main := filepath.Join(top, filepath.FromSlash(offer.Folder))
	if info, err := os.Stat(main); err != nil || !info.IsDir() {
		main = top
	}
	directory := filepath.Join(root, filepath.FromSlash(offer.Folder))
	// Git does not track empty directories, but a chat can have been opened in one.
	if err := ensureWorktreeFolder(root, directory); err != nil {
		return moveReady{}, err
	}
	folderID, err := network.FolderIdentity(directory)
	if err != nil {
		return moveReady{}, errors.New("the chat's folder is not in the checkout")
	}
	return moveReady{Directory: directory, WorktreeOf: main, DefinitionRoot: g.definitionRootFor(ctx, main, directory), FolderID: folderID, Branch: branch}, nil
}

// resolveProjectPath returns an existing checkout with the same normalized origin, or the next free
// projectsRoot path (<workspace>/projects/<slug>, suffixed -2.. on collision).
func (g *Gateway) resolveProjectPath(ctx context.Context, originKey, name string) (path string, reuse bool) {
	root := projectsRoot(g.workspaceFolder(ctx))
	if originKey != "" {
		if top, ok := g.projectWithOrigin(ctx, originKey, root); ok {
			return top, true
		}
	}
	slug := worktreeSlug(name)
	dir := filepath.Join(root, slug)
	for n := 2; n < 50; n++ {
		if _, err := os.Lstat(dir); err != nil {
			break
		}
		dir = filepath.Join(root, fmt.Sprintf("%s-%d", slug, n))
	}
	return dir, false
}

// ensureProjectCheckout reuses an existing checkout with the same normalized origin, or creates one
// under projectsRoot by cloning origin (or initializing an empty repository when origin is empty).
func (g *Gateway) ensureProjectCheckout(ctx context.Context, origin, originKey, name string, token native.GitHubToken, expectedOrigin string, cloneArgs []string) (top string, reuse bool, err error) {
	if originKey == "" {
		originKey = network.ResolveProjectOrigin(ctx, origin)
	}
	dir, reuse := g.resolveProjectPath(ctx, originKey, name)
	if err := ctx.Err(); err != nil {
		return "", false, err
	}
	if reuse {
		top, err = network.GitLine(ctx, dir, "rev-parse", "--show-toplevel")
		return top, true, err
	}
	root := projectsRoot(g.workspaceFolder(ctx))
	if err := os.MkdirAll(root, 0o700); err != nil {
		return "", false, err
	}
	args := []string{"init", "--quiet", dir}
	if origin != "" {
		args = append([]string{"clone", "--quiet"}, cloneArgs...)
		args = append(args, "--", origin, dir)
	}
	_, statErr := os.Lstat(dir)
	if err := network.RunGitHub(ctx, gitCloneTimeout, root, token, origin, expectedOrigin, args...); err != nil {
		if errors.Is(statErr, os.ErrNotExist) {
			// A clone cut short would otherwise be reused as the project's checkout.
			_ = os.RemoveAll(dir)
		}
		return "", false, err
	}
	top, err = network.GitLine(ctx, dir, "rev-parse", "--show-toplevel")
	return top, false, err
}

// moveGitHubToken resolves the moving account's identity for an HTTPS GitHub origin.
func (g *Gateway) moveGitHubToken(ctx context.Context, from, account string, offer moveOffer) (native.GitHubToken, error) {
	origin, err := url.Parse(offer.Origin)
	if err != nil || origin.Scheme != "https" || !strings.EqualFold(origin.Host, "github.com") {
		return native.GitHubToken{}, nil
	}
	info, err := session.StoredSession(ctx, g.store.Reader, offer.ID)
	if err != nil && !errors.Is(err, session.ErrSessionNotFound) {
		return native.GitHubToken{}, err
	}
	actor, _ := session.ActorFrom(ctx)
	if info.NodeID != from || !actor.CanWriteSession(info) {
		info = session.SessionInfo{}
	}
	info.ProjectOrigin = network.ResolveProjectOrigin(ctx, offer.Origin)
	_, identity, err := g.resolveGitIdentity(ctx, account, info, false)
	return identity.Material.Token, err
}

// moveProject reuses a checkout, clones with the account's credentials, or initializes a repository
// for the source's bundle when the remote is unavailable.
// shortcut: a repository with no origin makes a new copy for every chat moved, as nothing identifies it.
func (g *Gateway) moveProject(ctx context.Context, offer moveOffer, token native.GitHubToken) (top string, fromBundle bool, err error) {
	if offer.Origin != "" {
		if top, _, err := g.ensureProjectCheckout(ctx, offer.Origin, offer.OriginKey, offer.Name, token, "https://github.com/", nil); err == nil {
			return top, false, nil
		}
	}
	top, reused, err := g.ensureProjectCheckout(ctx, "", offer.OriginKey, offer.Name, native.GitHubToken{}, "", nil)
	return top, !reused, err
}

func (g *Gateway) projectWithOrigin(ctx context.Context, want, projects string) (string, bool) {
	if want == "" {
		return "", false
	}
	want = network.CanonicalOrigin(want)
	workspaces := g.trustedWorkspaces(ctx)
	seen := map[string]bool{}
	match := func(dir string) (string, bool) {
		if ctx.Err() != nil || paths.GitMetadataRequiresUserAccess(dir) {
			return "", false
		}
		top, _ := paths.CheckoutDefinition(filepath.Clean(dir))
		if top == "" || seen[top] {
			return "", false
		}
		seen[top] = true
		for _, workspace := range workspaces {
			if insideWorktrees(workspace, top) {
				return "", false
			}
		}
		remote := network.ProjectRemoteFromConfig(top)
		return top, network.CanonicalOrigin(network.ResolveProjectOrigin(ctx, remote)) == want
	}
	if recent, err := network.RecentIn(ctx, g.store.Reader); err == nil {
		for _, entry := range recent {
			if top, ok := match(entry.Directory); ok {
				return top, true
			}
		}
	}
	var discovered []ProjectRow
	cached := false
	if g.found.mu.TryLock() {
		cached = time.Since(g.found.at) < 10*time.Minute
		discovered = g.found.rows
		g.found.mu.Unlock()
	}
	if cached {
		for _, row := range discovered {
			for _, checkout := range row.Checkouts {
				if top, ok := match(checkout.Directory); ok {
					return top, true
				}
			}
		}
	} else if home, err := os.UserHomeDir(); err == nil {
		// A checkout lookup only needs the folder names, so a cold lookup skips project enrichment.
		for _, row := range discoverFolders(ctx, home, g.options.Home) {
			if top, ok := match(row.Directory); ok {
				return top, true
			}
		}
	}
	entries, _ := os.ReadDir(projects)
	for _, entry := range entries {
		if !entry.IsDir() {
			continue
		}
		if top, ok := match(filepath.Join(projects, entry.Name())); ok {
			return top, true
		}
	}
	return "", false
}

// addMoveWorktree checks head out in <folder>/worktrees/<hash>/<name> on ap/<name>: the branch is
// fast-forwarded when it exists here, behind head and free, else the next free ap/<slug>-N is cut at head.
func addMoveWorktree(ctx context.Context, folder, top, slug, head string) (root, branch string, err error) {
	parent := filepath.Join(worktreesRoot(folder), projectHash(top))
	if err := os.MkdirAll(parent, 0o700); err != nil {
		return "", "", err
	}
	inUse := map[string]bool{}
	if entries, err := network.ListWorktrees(ctx, top); err == nil {
		for _, entry := range entries {
			inUse[entry.Branch] = true
		}
	}
	for n := 1; n <= 50; n++ {
		name := slug
		if n > 1 {
			name = fmt.Sprintf("%s-%d", slug, n)
		}
		root, branch = filepath.Join(parent, name), "ap/"+name
		if _, err := os.Lstat(root); err == nil {
			continue
		}
		args := []string{"worktree", "add", "-b", branch, root, head}
		_, refErr := network.RunGit(ctx, network.GitTimeout, top, "show-ref", "--verify", "--quiet", "refs/heads/"+branch)
		if refErr == nil {
			if _, behind := network.RunGit(ctx, network.GitTimeout, top, "merge-base", "--is-ancestor", branch, head); inUse[branch] || behind != nil {
				continue
			}
			args = []string{"worktree", "add", root, branch}
		}
		if _, err := network.RunGit(ctx, gitSlowTimeout, top, args...); err != nil {
			return "", "", err
		}
		if refErr == nil { // An existing branch can be behind; a new one starts at head.
			if _, err := network.RunGit(ctx, network.GitTimeout, root, "merge", "--quiet", "--ff-only", head); err != nil {
				return "", "", err
			}
		}
		return root, branch, nil
	}
	return "", "", errors.New("no free branch name for this worktree")
}

// fetchMoveIncludes asks A for its include files (.env and the like) when this machine's copy of the
// project has none. Their names and contents are never logged.
func (g *Gateway) fetchMoveIncludes(ctx context.Context, from, account, id, root string) error {
	response, err := g.moveCall(ctx, from, account, http.MethodGet, "/api/mesh/moves/"+id+"/bundle?includes=1", nil)
	if err != nil {
		return err
	}
	defer response.Body.Close()
	reader := tar.NewReader(io.LimitReader(response.Body, maxMoveIncludes))
	for {
		header, err := reader.Next()
		if errors.Is(err, io.EOF) {
			return nil
		}
		if err != nil {
			return errors.New("the include files did not arrive intact")
		}
		name := filepath.FromSlash(header.Name)
		if header.Typeflag != tar.TypeReg || !filepath.IsLocal(name) {
			continue
		}
		target := filepath.Join(root, name)
		if err := os.MkdirAll(filepath.Dir(target), 0o700); err != nil {
			return err
		}
		out, err := os.OpenFile(target, os.O_CREATE|os.O_EXCL|os.O_WRONLY, fs.FileMode(header.Mode).Perm()|0o600)
		if errors.Is(err, fs.ErrExist) {
			continue
		}
		if err != nil {
			return err
		}
		_, err = io.Copy(out, reader)
		if err = errors.Join(err, out.Close()); err != nil {
			return err
		}
	}
}

// writeMoveIncludes streams the include files of top as a tar archive: regular files only.
func writeMoveIncludes(ctx context.Context, top string, w io.Writer) error {
	entries, err := worktreeIncludeEntries(ctx, top)
	if err != nil {
		return err
	}
	archive := tar.NewWriter(w)
	for _, entry := range entries {
		err := filepath.WalkDir(filepath.Join(top, filepath.FromSlash(entry)), func(path string, d fs.DirEntry, err error) error {
			if err != nil || !d.Type().IsRegular() {
				return err
			}
			info, err := d.Info()
			if err != nil {
				return err
			}
			rel, err := filepath.Rel(top, path)
			if err != nil {
				return err
			}
			if err := archive.WriteHeader(&tar.Header{Name: filepath.ToSlash(rel), Mode: int64(info.Mode().Perm()), Size: info.Size(), Typeflag: tar.TypeReg}); err != nil {
				return err
			}
			file, err := os.Open(path)
			if err != nil {
				return err
			}
			_, err = io.Copy(archive, file)
			return errors.Join(err, file.Close())
		})
		if err != nil {
			return err
		}
	}
	return archive.Close()
}

// cloneURL is raw without the credentials in it (an ssh user name stays), or "" when the remote has no origin key.
func cloneURL(raw string) string {
	raw = strings.TrimSpace(raw)
	if network.NormalizeProjectOrigin(raw) == "" {
		return ""
	}
	if u, err := url.Parse(raw); err == nil && u.Host != "" && u.User != nil {
		if u.Scheme == "ssh" {
			u.User = url.User(u.User.Username())
		} else {
			u.User = nil
		}
		return u.String()
	}
	return raw
}
