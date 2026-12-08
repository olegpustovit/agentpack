package gateway

import (
	"bytes"
	"cmp"
	"context"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"maps"
	"math"
	"net/http"
	"net/url"
	"slices"
	"strconv"
	"strings"
	"time"

	"github.com/olegpustovit/agentpack/internal/gateway/mesh"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/registry"
	"github.com/olegpustovit/agentpack/internal/state"
)

const syncPageLimit = 4 << 20

const replicationVersion = state.ReplicationVersion

type stateChangePage struct {
	reachable bool
	lag       int64
	Schema    int                    `json:"schema"`
	SiteID    []byte                 `json:"site_id"`
	Origin    []byte                 `json:"origin,omitempty"`
	Positions []state.OriginPosition `json:"positions,omitempty"`
	Next      int64                  `json:"next"`
	Changes   []state.Change         `json:"changes,omitempty"`
	Transfer  *stateTransfer         `json:"transfer,omitempty"`
	Data      []byte                 `json:"data,omitempty"`
	Offset    int64                  `json:"offset,omitempty"`
	// Reset asks the puller to restart from 0: its cursor is past this (restored) database.
	Reset bool `json:"reset,omitempty"`
}

// peerOnly requires the identity attached by ServePeer, never a caller's header.
func (g *Gateway) peerOnly(next http.HandlerFunc) http.HandlerFunc {
	return func(w http.ResponseWriter, r *http.Request) {
		peer, _ := r.Context().Value(replicaPeerKey{}).(string)
		if g.peer(peer).Node == "" {
			http.Error(w, "replication requires enrollment on both machines", http.StatusForbidden)
			return
		}
		next(w, r)
	}
}

// peer is the enrolled peer for id; Node is "" when it is not enrolled. Mesh peers also share state.
func (g *Gateway) peer(id string) registry.PeerReplica {
	if g.options.Library.Store == nil || id == "" {
		return registry.PeerReplica{}
	}
	peer, _ := g.options.Library.Store.Peer(id)
	return peer
}

func (g *Gateway) registerStateSync(mux routeRegistrar) {
	mux.HandleFunc("GET /api/sync/events", g.peerOnly(func(w http.ResponseWriter, r *http.Request) {
		peer, _ := r.Context().Value(replicaPeerKey{}).(string)
		if !g.peer(peer).Mesh {
			http.Error(w, "mesh replication requires explicit enrollment on both machines", http.StatusForbidden)
			return
		}
		g.serveEvents(w, r)
	}))
	// A new Main asks the old one to stop Main-only work before its switch replicates.
	mux.HandleFunc("POST /api/sync/main/release", g.peerOnly(func(w http.ResponseWriter, r *http.Request) {
		peer, _ := r.Context().Value(replicaPeerKey{}).(string)
		if !g.peer(peer).Mesh {
			http.Error(w, "mesh replication requires explicit enrollment on both machines", http.StatusForbidden)
			return
		}
		var body struct {
			Epoch     int64  `json:"epoch"`
			CrewEpoch *int64 `json:"crew_epoch,omitempty"`
		}
		if err := json.NewDecoder(io.LimitReader(r.Body, 1024)).Decode(&body); err != nil {
			badRequest(w, "invalid release request")
			return
		}
		if body.CrewEpoch != nil {
			release, err := g.store.ReleaseCrewAuthority(r.Context(), *body.CrewEpoch, peer)
			if errors.Is(err, state.ErrCrewUnavailable) {
				obs.From(r.Context()).Fail(err)
				http.Error(w, "crew writer release unavailable", http.StatusConflict)
				return
			}
			if err != nil {
				fail(w, r, err)
				return
			}
			network.WriteJSON(w, release)
			return
		}
		released, err := g.store.ReleaseMain(r.Context(), body.Epoch)
		if errors.Is(err, state.ErrMainChanged) {
			http.Error(w, err.Error(), http.StatusConflict)
			return
		}
		if err != nil {
			fail(w, r, err)
			return
		}
		network.WriteJSON(w, map[string]bool{"released": released})
	}))
	mux.HandleFunc("GET /api/sync/log", g.peerOnly(g.serveOriginLog))
}

func (g *Gateway) serveOriginLog(w http.ResponseWriter, r *http.Request) {
	peer, _ := r.Context().Value(replicaPeerKey{}).(string)
	if !g.peer(peer).Mesh {
		http.Error(w, "mesh replication requires explicit enrollment on both machines", http.StatusForbidden)
		return
	}
	query := r.URL.Query()
	schema, err := strconv.Atoi(query.Get("schema"))
	if err != nil {
		http.Error(w, "invalid schema version", http.StatusBadRequest)
		return
	}
	if schema != replicationVersion {
		w.WriteHeader(http.StatusConflict)
		network.WriteJSON(w, stateChangePage{Schema: replicationVersion})
		return
	}
	if query.Has("transfer") {
		g.serveStateTransfer(w, r, peer)
		return
	}
	ctx := r.Context()
	replicator := g.store.Replicator()
	site, err := g.store.SiteID(ctx)
	if err != nil {
		fail(w, r, err)
		return
	}
	page := stateChangePage{Schema: replicationVersion, SiteID: site}
	if !query.Has("origin") {
		if query.Has("after") || query.Has("max_bytes") {
			badRequest(w, "origin required")
			return
		}
		page.Positions, err = replicator.Positions(ctx)
		if err != nil {
			fail(w, r, err)
			return
		}
		network.WriteJSON(w, page)
		return
	}
	origin, err := hex.DecodeString(query.Get("origin"))
	after, afterErr := strconv.ParseInt(query.Get("after"), 10, 64)
	budget := syncPageLimit - 1024
	if query.Has("max_bytes") {
		var limitErr error
		budget, limitErr = strconv.Atoi(query.Get("max_bytes"))
		if limitErr != nil || budget < 2 || budget > syncPageLimit-1024 {
			badRequest(w, "invalid sync page limit")
			return
		}
	}
	if err != nil || len(origin) != 16 || afterErr != nil || after < 0 {
		badRequest(w, "invalid sync origin or cursor")
		return
	}
	page.Origin = origin
	var rows json.RawMessage
	rows, page.Next, err = replicator.LogPage(ctx, origin, after, budget)
	var oversized *state.ChangeVersionTooLargeError
	if errors.As(err, &oversized) {
		page.Next = oversized.Version
		page.Transfer, err = g.newStateTransfer(ctx, peer, page.Next, origin)
	}
	switch {
	case errors.Is(err, state.ErrCursorAhead):
		w.WriteHeader(http.StatusConflict)
		page.Reset = true
		network.WriteJSON(w, page)
		return
	case err != nil:
		fail(w, r, err)
		return
	}
	if bytes.Equal(origin, site) {
		if err := replicator.NoteServed(page.Next); err != nil {
			fail(w, r, err)
			return
		}
	}
	if err := replicator.Acknowledge(ctx, peer, origin, after); err != nil {
		fail(w, r, err)
		return
	}
	network.WriteJSON(w, struct {
		stateChangePage
		Changes json.RawMessage `json:"changes,omitempty"`
	}{page, rows})
}

// ReleaseMain asks the current Main, through the local gateway, to hand over epoch before
// `gateway main set` switches to this machine.
func ReleaseMain(ctx context.Context, home, node string, epoch int64) error {
	body, _ := json.Marshal(map[string]int64{"epoch": epoch})
	_, err := NodeRequest(ctx, home, http.MethodPost, "/api/sync/main/release?"+url.Values{"node": {node}}.Encode(), bytes.NewReader(body))
	return err
}

// ReleaseMainCrew requests a durable fence from the pinned writer via the enrolled peer transport.
func ReleaseMainCrew(ctx context.Context, home, node, successor string, epoch int64) (state.CrewAuthority, error) {
	body, _ := json.Marshal(map[string]int64{"crew_epoch": epoch})
	result, err := NodeRequest(ctx, home, http.MethodPost, "/api/sync/main/release?"+url.Values{"node": {node}}.Encode(), bytes.NewReader(body))
	if err != nil {
		return state.CrewAuthority{}, err
	}
	var release state.CrewAuthority
	if err := json.Unmarshal(result, &release); err != nil || release.NodeID != node || release.Epoch != epoch || release.ReleasedTo != successor || len(release.ReleaseOrigin) != 16 || release.ReleaseWatermark <= 0 {
		return state.CrewAuthority{}, state.ErrCrewUnavailable
	}
	return release, nil
}

var (
	errSyncNeedsUpdate = errors.New("peer needs update")
	errSyncNeedsTrust  = errors.New("replication requires enrollment on both machines")
	errSyncReset       = errors.New("peer database was restored")
)

func fetchStatePage(ctx context.Context, client *http.Client, target *url.URL, after int64, origin []byte) (stateChangePage, error) {
	var page stateChangePage
	endpoint := target.JoinPath("/api/sync/log")
	query := url.Values{"schema": {strconv.Itoa(replicationVersion)}}
	if origin != nil {
		query.Set("origin", hex.EncodeToString(origin))
		query.Set("after", strconv.FormatInt(after, 10))
	}
	endpoint.RawQuery = query.Encode()
	request, err := http.NewRequestWithContext(ctx, http.MethodGet, endpoint.String(), nil)
	if err != nil {
		return page, err
	}
	request.Header.Set("traceparent", obs.TraceParent(ctx))
	response, err := client.Do(request)
	if err != nil {
		return page, errors.New("state peer is unreachable")
	}
	defer response.Body.Close()
	page.reachable = true
	switch response.StatusCode {
	case http.StatusConflict:
		_ = json.NewDecoder(io.LimitReader(response.Body, 1024)).Decode(&page)
		if page.Reset && page.Schema == replicationVersion {
			return page, errSyncReset
		}
		return page, errSyncNeedsUpdate
	case http.StatusForbidden:
		return page, errSyncNeedsTrust
	case http.StatusNotFound:
		return page, errSyncNeedsUpdate
	case http.StatusOK:
	default:
		return page, fmt.Errorf("state peer returned HTTP %d", response.StatusCode)
	}
	body, err := io.ReadAll(io.LimitReader(response.Body, syncPageLimit+1))
	if err != nil || len(body) > syncPageLimit {
		return page, errors.New("state page is incomplete or too large")
	}
	if err := json.Unmarshal(body, &page); err != nil {
		return page, errors.New("invalid state page")
	}
	if page.Schema != replicationVersion {
		return page, errSyncNeedsUpdate
	}
	if len(page.SiteID) != 16 || page.Next < after || !bytes.Equal(page.Origin, origin) || len(page.Data) != 0 || page.Offset != 0 {
		return page, errors.New("invalid state page identity or cursor")
	}
	if origin == nil {
		if len(page.Changes) != 0 || page.Transfer != nil {
			return page, errors.New("unexpected changes in log index")
		}
		seen := map[string]bool{}
		for _, p := range page.Positions {
			if len(p.Origin) != 16 || p.Seq < 0 || seen[string(p.Origin)] {
				return page, errors.New("invalid log index position")
			}
			seen[string(p.Origin)] = true
		}
		return page, nil
	}
	if len(page.Positions) != 0 {
		return page, errors.New("unexpected log index in page")
	}
	if page.Transfer != nil {
		if page.Next <= after || len(page.Changes) != 0 {
			return page, errors.New("invalid state transfer envelope")
		}
		page.Changes, err = fetchStateTransfer(ctx, client, target, page)
		if err != nil {
			return page, err
		}
	}
	for _, c := range page.Changes {
		if c.OriginSeq <= after || c.OriginSeq > page.Next || c.DBVersion != c.OriginSeq || !bytes.Equal(c.SiteID, origin) {
			return page, errors.New("unexpected batch in log page")
		}
	}
	return page, nil
}

// Pull positions belong to origins, never to the machine serving their copies.
func pullState(ctx context.Context, store *state.Store, client *http.Client, target *url.URL, progress func(stateChangePage)) (stateChangePage, bool, error) {
	local, err := store.SiteID(ctx)
	if err != nil {
		return stateChangePage{}, false, err
	}
	index, err := fetchStatePage(ctx, client, target, 0, nil)
	if err != nil {
		return index, false, err
	}
	if bytes.Equal(index.SiteID, local) {
		return index, false, errors.New("cannot replicate a copy of the local database")
	}
	replicator := store.Replicator()
	positions, err := replicator.Positions(ctx)
	if err != nil {
		return index, false, err
	}
	cursors := make(map[string]int64, len(positions))
	for _, p := range positions {
		cursors[string(p.Origin)] = p.Seq
	}
	// Count unapplied batches the peer can serve, including its relayed origins.
	measure := func() {
		index.lag = 0
		for _, p := range index.Positions {
			if !bytes.Equal(p.Origin, local) {
				missing := max(0, p.Seq-cursors[string(p.Origin)])
				index.lag += min(math.MaxInt64-index.lag, missing)
			}
		}
	}
	measure()
	changed := false
	for _, p := range index.Positions {
		if bytes.Equal(p.Origin, local) {
			continue
		}
		origin := string(p.Origin)
		after := cursors[origin]
		if bytes.Equal(p.Origin, index.SiteID) {
			index.Next = p.Seq
		}
		// A relay can be older than the local copy. Its log is still useful
		// to other machines that have not pulled the origin as far.
		if after > p.Seq {
			if !bytes.Equal(p.Origin, index.SiteID) {
				continue
			}
			if err := replicator.RecoverPosition(ctx, p.Origin); err != nil {
				return index, changed, err
			}
			after, err = replicator.Position(ctx, p.Origin)
			if err != nil {
				return index, changed, err
			}
			cursors[origin] = after
			measure()
			if after > p.Seq {
				continue
			}
		}
		for {
			page, err := fetchStatePage(ctx, client, target, after, p.Origin)
			if err != nil {
				return index, changed, err
			}
			if !bytes.Equal(index.SiteID, page.SiteID) {
				return index, changed, errors.New("peer database changed during pull")
			}
			if page.Next == after && after < p.Seq {
				return index, changed, errors.New("peer log head moved backwards during pull")
			}
			rejected, err := replicator.ApplyLog(ctx, page.Changes, p.Origin, page.Next)
			if err != nil {
				return index, changed, err
			}
			if len(rejected) > 0 {
				_, event := obs.Start(ctx, "state.sync", "quarantine")
				event.Set("count", len(rejected))
				event.Set("version", rejected[0].Version)
				event.Fail(errors.New("replicated change quarantined"))
				event.End()
			}
			changed = changed || len(page.Changes) > len(rejected)
			cursors[origin] = page.Next
			measure()
			if page.Next >= p.Seq {
				break
			}
			// Publish only while multiple pages are in flight. Normal one-page
			// pulls publish the final contact without a transient lag event.
			if progress != nil {
				progress(index)
			}
			after = page.Next
		}
	}
	return index, changed, nil
}

// runReplicationEffects is the one consumer of the tables peer pages changed.
func (g *Gateway) runReplicationEffects(ctx context.Context) {
	replicator := g.store.Replicator()
	for {
		select {
		case <-ctx.Done():
			return
		case <-replicator.Changed():
			g.replicationApplied(ctx, replicator.TakeChanged())
		}
	}
}

func (g *Gateway) replicationApplied(ctx context.Context, tables map[string]bool) {
	if len(tables) == 0 {
		return
	}
	if library := g.options.Library.Store; library != nil && slices.ContainsFunc(slices.Collect(maps.Keys(tables)), func(table string) bool { return strings.HasPrefix(table, "registry_") }) {
		g.reconcileProjectPacks(ctx)
		err := library.MergeHeads()
		if err == nil {
			_, err = library.CollectGarbage()
		}
		if err != nil {
			_, event := obs.Start(ctx, "sync.pull", "merge library")
			event.Fail(err)
			event.End()
		}
	}
	if tables["project_packs"] || tables["registry_heads"] || tables["registry_objects"] {
		g.reconcileProjectPacks(ctx)
	}
	g.credentialsChanged()
	if tables["agent_credentials"] {
		select {
		case g.signInWake <- struct{}{}:
		default:
		}
	}
	g.wakeArchive()
}

func (g *Gateway) wakeStatePeer(peer string) {
	if value, ok := g.statePulls.Load(peer); ok {
		select {
		case value.(chan struct{}) <- struct{}{}:
		default:
		}
	}
}

// A gateway does not renew a rotating token until it has caught up after a start or a wake: the row it
// holds may name a token the mesh has already spent.
const (
	catchUpLimit = 3 * time.Minute  // then renew anyway, so an all-offline mesh keeps working
	wakeGap      = 90 * time.Second // more than this between two looks means the machine slept
)

// wallNow drops the monotonic reading, which does not advance while the machine sleeps.
func (g *Gateway) wallNow() time.Time {
	if g.clock != nil {
		return g.clock().Round(0)
	}
	return time.Now().Round(0)
}

// noticeWake restarts the catch-up wait, and pulls at once, when the wall clock jumped since the last look.
func (g *Gateway) noticeWake() {
	now := g.wallNow()
	last := g.lastLook.Swap(now.UnixNano())
	if last == 0 || now.Sub(time.Unix(0, last)) <= wakeGap {
		return
	}
	g.syncSince.Store(now.UnixNano())
	g.statePulls.Range(func(peer, _ any) bool {
		g.wakeStatePeer(peer.(string))
		return true
	})
}

// caughtUp reports that state has been pulled since the start or last wake (from Main, when another
// machine is Main), that there is nothing to pull from, or that catchUpLimit passed without it.
func (g *Gateway) caughtUp() bool {
	g.noticeWake()
	if g.options.Library.Store == nil {
		return true
	}
	since := time.Unix(0, g.syncSince.Load())
	if g.wallNow().Sub(since) >= catchUpLimit {
		return true
	}
	peers, err := g.options.Library.Store.ListPeers()
	if err != nil {
		return false
	}
	self, err := g.nodeID(context.Background())
	if err != nil {
		return false
	}
	roles, err := g.store.Main(context.Background())
	if err != nil {
		return false
	}
	enrolled := false
	for _, peer := range peers {
		if !peer.Mesh {
			continue
		}
		enrolled = true
		if roles.MainNode != "" && roles.MainNode != self && roles.MainNode != peer.Node {
			continue
		}
		if value, ok := g.replicaStatus.Load(peer.Node); ok && value.(replicaContact).LastSuccess.After(since) {
			return true
		}
	}
	return !enrolled
}

// awaitCaughtUp polls caughtUp until deadline. It reports false when ctx or the gateway ended.
func (g *Gateway) awaitCaughtUp(ctx context.Context, deadline time.Time) bool {
	for !g.caughtUp() && g.wallNow().Before(deadline) {
		select {
		case <-ctx.Done():
			return false
		case <-g.done:
			return false
		case <-time.After(cmp.Or(g.catchUpPoll, time.Second)):
		}
	}
	return true
}

// The manager owns worker lifetimes; each peer pulls independently so one offline node cannot stall the mesh.
func (g *Gateway) runStateSync(ctx context.Context) {
	if g.logs != nil {
		nodeID, _ := g.store.NodeID(ctx)
		ctx = obs.WithSink(ctx, g.logs, obs.BuildMetadata(g.options.Version, nodeID, "gateway"))
	}
	if err := g.store.Mesh().Publish(ctx, g.selfIdentity(ctx).displayName(), g.options.Version); err != nil {
		_, event := obs.Start(ctx, "sync.pull", "register node")
		event.Fail(err)
		event.End()
	}
	if g.options.Library.Store == nil {
		return
	}
	type running struct {
		cancel context.CancelFunc
		done   chan struct{}
	}
	peers := map[string]running{}
	defer func() {
		for _, p := range peers {
			p.cancel()
		}
		for _, p := range peers {
			<-p.done
		}
	}()
	events, unsubscribe := g.listen()
	defer func() { unsubscribe() }()
	ticker := time.NewTicker(30 * time.Second)
	defer ticker.Stop()
	var discovered time.Time
	for {
		if err := g.cleanStateTransfers(time.Now()); err != nil {
			_, event := obs.Start(ctx, "sync.pull", "clean expired transfers")
			event.Fail(err)
			event.End()
		}
		// Pairing must not wait for someone to open the web UI; replication events rerun this loop, so probe at most once a tick.
		if time.Since(discovered) >= 30*time.Second {
			discovered = time.Now()
			discover := g.events.nodes
			if discover == nil {
				discover = g.tailnetNodes
			}
			_, _ = discover(ctx)
		}
		list, err := g.options.Library.Store.ListPeers()
		if err != nil {
			_, event := obs.Start(ctx, "sync.pull", "list peers")
			event.Fail(err)
			event.End()
		} else {
			present := map[string]bool{}
			for _, peer := range list {
				if !peer.Mesh {
					continue
				}
				present[peer.Node] = true
				if prior, ok := peers[peer.Node]; ok {
					select {
					case <-prior.done:
						delete(peers, peer.Node)
					default:
						continue
					}
				}
				peerCtx, cancel := context.WithCancel(ctx)
				done := make(chan struct{})
				wake := make(chan struct{}, 1)
				g.statePulls.Store(peer.Node, wake)
				peers[peer.Node] = running{cancel, done}
				obs.Go("gateway.state_peer", func() {
					defer close(done)
					defer g.statePulls.Delete(peer.Node)
					g.runStatePeer(peerCtx, peer.Node, wake, 30*time.Second, g.tailnetTarget)
				})
			}
			for id, p := range peers {
				if !present[id] {
					p.cancel()
					<-p.done
					delete(peers, id)
				}
			}
		}
	waitForTick:
		for {
			select {
			case <-ctx.Done():
				return
			case message, open := <-events:
				if !open {
					unsubscribe()
					events, unsubscribe = g.listen()
				} else if message.Topic == "replication" && message.Node == "" {
					break waitForTick
				}
			case <-ticker.C:
				break waitForTick
			}
		}
	}
}

// peerPullFailure is the diagnostic class for a pull error. Tailscale "unavailable" and dial
// "unreachable" are one outage: recording each flap was the 2819/1482 telemetry burst.
// contact.Error still keeps the original text for topology.
func peerPullFailure(err error) string {
	if err == nil {
		return ""
	}
	return peerPullFailureMessage(err.Error())
}

func peerPullFailureMessage(msg string) string {
	if msg == "" {
		return ""
	}
	switch {
	case msg == "node is unavailable or not allowed",
		msg == "state peer is unreachable",
		msg == "state transfer peer is unreachable",
		strings.Contains(msg, "Tailscale is unavailable"):
		return "peer is unreachable"
	default:
		return msg
	}
}

func (g *Gateway) runStatePeer(ctx context.Context, peer string, wake <-chan struct{}, interval time.Duration, targetFor func(context.Context, string) (*url.URL, error)) {
	delay := time.Second
	client := &http.Client{Transport: mesh.Transport, CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse }}
	// A peer failing the same way on every retry is recorded once; each record is a replicated write.
	lastFailure := ""
	for {
		if !g.peer(peer).Mesh {
			return
		}
		pullCtx, cancel := context.WithTimeout(ctx, time.Minute)
		pullCtx, event := obs.Start(pullCtx, "sync.pull", "state")
		target, err := targetFor(pullCtx, peer)
		var page stateChangePage
		var changed bool
		previous, known := g.replicaStatus.Load(peer)
		prior, _ := previous.(replicaContact)
		if err == nil {
			page, changed, err = pullState(pullCtx, g.store, client, target, func(update stateChangePage) {
				contact := replicaContact{
					Reachable: true, At: time.Now().UTC(), LastSuccess: prior.LastSuccess,
					Schema: update.Schema, Version: update.Next, Lag: update.lag,
				}
				g.replicaStatus.Store(peer, contact)
				if !prior.Reachable {
					g.emitEvent(eventMessage{Topic: "nodes"})
				}
				if !known || prior.Error != "" || !prior.Reachable || prior.Lag != contact.Lag || prior.Schema != contact.Schema {
					g.emitEvent(eventMessage{Topic: "replication"})
				}
				prior, known = contact, true
			})
		}
		cancel()
		if ctx.Err() != nil {
			return
		}
		contact := replicaContact{Reachable: page.reachable, At: time.Now().UTC(), Schema: page.Schema, Version: page.Next, Lag: page.lag}
		contact.LastSuccess = prior.LastSuccess
		if err == nil {
			contact.LastSuccess = contact.At
		}
		wait := interval
		failure := peerPullFailure(err)
		if err != nil {
			contact.Error = err.Error()
			contact.NeedsUpdate = errors.Is(err, errSyncNeedsUpdate)
			contact.NeedsTrust = errors.Is(err, errSyncNeedsTrust)
			wait = min(delay, interval)
			delay = min(delay*2, interval)
		} else {
			delay = time.Second
		}
		g.replicaStatus.Store(peer, contact)
		if prior.Reachable != contact.Reachable {
			g.emitEvent(eventMessage{Topic: "nodes"})
		}
		if !known || prior.Reachable != contact.Reachable || peerPullFailureMessage(prior.Error) != failure ||
			prior.NeedsUpdate != contact.NeedsUpdate || prior.Schema != contact.Schema || prior.Lag != contact.Lag {
			g.emitEvent(eventMessage{Topic: "replication"})
		}
		if err != nil {
			if failure != lastFailure {
				event.Fail(err)
				event.End()
			}
		} else if changed {
			event.End()
		}
		lastFailure = failure
		timer := time.NewTimer(wait)
		select {
		case <-ctx.Done():
			timer.Stop()
			return
		case <-wake:
			timer.Stop()
		case <-timer.C:
		}
	}
}
