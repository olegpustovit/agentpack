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
	Schema    int            `json:"schema"`
	SiteID    []byte         `json:"site_id"`
	Next      int64          `json:"next"`
	Changes   []state.Change `json:"changes"`
	Transfer  *stateTransfer `json:"transfer,omitempty"`
	Data      []byte         `json:"data,omitempty"`
	Offset    int64          `json:"offset,omitempty"`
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
			Epoch int64 `json:"epoch"`
		}
		if err := json.NewDecoder(io.LimitReader(r.Body, 1024)).Decode(&body); err != nil {
			badRequest(w, "invalid release request")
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
	mux.HandleFunc("GET /api/sync/changes", g.peerOnly(func(w http.ResponseWriter, r *http.Request) {
		peer, _ := r.Context().Value(replicaPeerKey{}).(string)
		if !g.peer(peer).Mesh {
			http.Error(w, "mesh replication requires explicit enrollment on both machines", http.StatusForbidden)
			return
		}
		schema, err := strconv.Atoi(r.URL.Query().Get("schema"))
		if err != nil {
			http.Error(w, "invalid schema version", http.StatusBadRequest)
			return
		}
		if schema != replicationVersion {
			w.Header().Set("Content-Type", "application/json")
			w.WriteHeader(http.StatusConflict)
			network.WriteJSON(w, struct {
				Schema     int `json:"schema"`
				PeerSchema int `json:"peer_schema"`
			}{replicationVersion, schema})
			return
		}
		if r.URL.Query().Has("transfer") {
			g.serveStateTransfer(w, r, peer)
			return
		}
		sinceText := r.URL.Query().Get("since")
		since := int64(0)
		if sinceText != "" {
			since, err = strconv.ParseInt(sinceText, 10, 64)
		}
		if err != nil || since < 0 {
			http.Error(w, "invalid sync cursor", http.StatusBadRequest)
			return
		}
		var exclude []byte
		if raw := r.URL.Query().Get("exclude"); raw != "" {
			exclude, err = hex.DecodeString(raw)
			if err != nil || len(exclude) != 16 {
				http.Error(w, "invalid excluded site", http.StatusBadRequest)
				return
			}
		}
		site, err := g.store.SiteID(r.Context())
		rows := json.RawMessage("[]")
		var next int64
		// Reserve space for the envelope in the 4 MiB response limit.
		if err == nil && sinceText != "" {
			rows, next, err = g.store.Replicator().ChangePage(r.Context(), since, exclude, syncPageLimit-1024)
		}
		var oversized *state.ChangeVersionTooLargeError
		if errors.As(err, &oversized) {
			var transfer *stateTransfer
			transfer, err = g.newStateTransfer(r.Context(), peer, oversized.Version, exclude)
			if err == nil {
				network.WriteJSON(w, stateChangePage{Schema: replicationVersion, SiteID: site, Next: oversized.Version, Transfer: transfer})
				return
			}
		}
		if errors.Is(err, state.ErrCursorAhead) {
			w.Header().Set("Content-Type", "application/json")
			w.WriteHeader(http.StatusConflict)
			network.WriteJSON(w, stateChangePage{Schema: replicationVersion, SiteID: site, Reset: true})
			return
		}
		if err == nil {
			err = g.store.Replicator().NoteServed(next)
		}
		if err != nil {
			if event := obs.From(r.Context()); event != nil {
				event.Fail(err)
			}
			status := http.StatusInternalServerError
			if errors.Is(err, state.ErrChangeVersionTooLarge) {
				status = http.StatusRequestEntityTooLarge
			}
			http.Error(w, "state changes unavailable", status)
			return
		}
		// The page is already encoded; the outer Changes field shadows the decoded one.
		network.WriteJSON(w, struct {
			stateChangePage
			Changes json.RawMessage `json:"changes"`
		}{stateChangePage{Schema: replicationVersion, SiteID: site, Next: next}, rows})
	}))
}

// ReleaseMain asks the current Main, through the local gateway, to hand over epoch before
// `gateway main set` switches to this machine.
func ReleaseMain(ctx context.Context, home, node string, epoch int64) error {
	body, _ := json.Marshal(map[string]int64{"epoch": epoch})
	_, err := NodeRequest(ctx, home, http.MethodPost, "/api/sync/main/release?"+url.Values{"node": {node}}.Encode(), bytes.NewReader(body))
	return err
}

var (
	errSyncNeedsUpdate = errors.New("peer needs update")
	errSyncNeedsTrust  = errors.New("replication requires enrollment on both machines")
	errSyncReset       = errors.New("peer database was restored")
)

func fetchStatePage(ctx context.Context, client *http.Client, target *url.URL, since int64, exclude []byte) (stateChangePage, error) {
	var page stateChangePage
	endpoint := target.JoinPath("/api/sync/changes")
	query := url.Values{"schema": {strconv.Itoa(replicationVersion)}, "since": {strconv.FormatInt(since, 10)}, "exclude": {hex.EncodeToString(exclude)}}
	if since < 0 {
		query.Del("since")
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
	if response.StatusCode == http.StatusConflict {
		_ = json.NewDecoder(io.LimitReader(response.Body, 1024)).Decode(&page)
		if page.Reset && page.Schema == replicationVersion {
			return page, errSyncReset
		}
		return page, errSyncNeedsUpdate
	}
	if response.StatusCode == http.StatusForbidden {
		return page, errSyncNeedsTrust
	}
	if response.StatusCode == http.StatusNotFound {
		return page, errSyncNeedsUpdate
	}
	if response.StatusCode != http.StatusOK {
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
	if len(page.SiteID) != 16 || page.Next < since {
		return page, errors.New("invalid state page identity or cursor")
	}
	if len(page.Data) != 0 || page.Offset != 0 {
		return page, errors.New("unexpected state transfer data")
	}
	if page.Transfer != nil {
		if since < 0 || page.Next <= since || len(page.Changes) != 0 || len(page.Data) != 0 {
			return page, errors.New("invalid state transfer envelope")
		}
		page.Changes, err = fetchStateTransfer(ctx, client, target, page)
		if err != nil {
			return page, err
		}
	}
	return page, nil
}

// pullState resumes each source by its immutable site ID, including after gateway restarts.
// site is the source's ID from the previous pull, or nil to ask for it first.
func pullState(ctx context.Context, store *state.Store, client *http.Client, target *url.URL, site []byte) (stateChangePage, bool, error) {
	local, err := store.SiteID(ctx)
	if err != nil {
		return stateChangePage{}, false, err
	}
	cached := site != nil
	if !cached {
		page, err := fetchStatePage(ctx, client, target, -1, local)
		if err != nil {
			return page, false, err
		}
		site = page.SiteID
	}
	if bytes.Equal(site, local) {
		return stateChangePage{SiteID: site, reachable: true}, false, errors.New("cannot replicate a copy of the local database")
	}
	since, err := store.Replicator().Cursor(ctx, site)
	if err != nil {
		return stateChangePage{}, false, err
	}
	changed := false
	page, err := fetchStatePage(ctx, client, target, since, local)
	if errors.Is(err, errSyncReset) && bytes.Equal(site, page.SiteID) {
		if err := store.Replicator().ResetCursor(ctx, site); err != nil {
			return page, false, err
		}
		since = 0
		page, err = fetchStatePage(ctx, client, target, since, local)
	}
	if err != nil {
		return page, changed, err
	}
	if cached && !bytes.Equal(site, page.SiteID) {
		// The cached ID is stale: the peer replaced its database.
		return pullState(ctx, store, client, target, nil)
	}
	for {
		if !bytes.Equal(site, page.SiteID) {
			return page, changed, errors.New("peer database identity changed during transfer")
		}
		rejected, err := store.Replicator().ApplyPage(ctx, page.Changes, site, page.Next)
		if err != nil {
			return page, changed, err
		}
		if len(rejected) > 0 {
			_, event := obs.Start(ctx, "state.sync", "quarantine")
			event.Set("count", len(rejected))
			event.Set("peer_site", hex.EncodeToString(site))
			event.Set("version", rejected[0].Version)
			event.Fail(errors.New(rejected[0].Reason))
			event.End()
		}
		changed = changed || len(page.Changes) > len(rejected)
		if page.Next == since || len(page.Changes) == 0 {
			return page, changed, nil
		}
		since = page.Next
		page, err = fetchStatePage(ctx, client, target, since, local)
		if err != nil {
			return page, changed, err
		}
	}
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
	for {
		if err := g.cleanStateTransfers(time.Now()); err != nil {
			_, event := obs.Start(ctx, "sync.pull", "clean expired transfers")
			event.Fail(err)
			event.End()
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

func peerReplicationLag(peerVersion, cursor int64) int64 {
	lag := peerVersion - cursor
	if lag < 0 {
		return 0
	}
	return lag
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
	var site []byte
	for {
		if !g.peer(peer).Mesh {
			return
		}
		pullCtx, cancel := context.WithTimeout(ctx, time.Minute)
		pullCtx, event := obs.Start(pullCtx, "sync.pull", "state")
		target, err := targetFor(pullCtx, peer)
		var page stateChangePage
		var changed bool
		if err == nil {
			page, changed, err = pullState(pullCtx, g.store, client, target, site)
		}
		site = nil
		if err == nil {
			site = page.SiteID
		}
		cancel()
		if ctx.Err() != nil {
			return
		}
		contact := replicaContact{Reachable: page.reachable, At: time.Now().UTC(), Schema: page.Schema, Version: page.Next}
		previous, known := g.replicaStatus.Load(peer)
		prior, _ := previous.(replicaContact)
		contact.LastSuccess = prior.LastSuccess
		if err == nil {
			contact.LastSuccess = contact.At
			if cursor, cerr := g.store.Replicator().Cursor(pullCtx, page.SiteID); cerr == nil {
				lag := peerReplicationLag(page.Next, cursor)
				contact.Lag = &lag
			}
		} else if len(site) == 16 && prior.Version > 0 {
			if cursor, cerr := g.store.Replicator().Cursor(pullCtx, site); cerr == nil {
				lag := peerReplicationLag(prior.Version, cursor)
				if lag > 0 {
					contact.Lag = &lag
				}
			}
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
		if !known || prior.Reachable != contact.Reachable || peerPullFailureMessage(prior.Error) != failure ||
			prior.NeedsUpdate != contact.NeedsUpdate || prior.Schema != contact.Schema {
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
