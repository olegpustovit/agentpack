package gateway

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net"
	"net/http"
	"net/url"
	"slices"
	"strconv"
	"strings"
	"time"

	"github.com/tmaxmax/go-sse"

	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/session"
)

type conversationStreamFrame struct {
	event string
	seq   int64
	body  json.RawMessage
}

var errConversationStreamUnsupported = errors.New("owning gateway does not support the conversation stream")

// The open tab follows the owner from the newest sequence it already has in its local snapshot.
func (g *Gateway) followConversation(r *http.Request) <-chan conversationStreamFrame {
	id, node := r.URL.Query().Get("session"), r.URL.Query().Get("owner")
	if r.URL.Path != "/api/events" || !network.ValidSessionID(id) || len(id) > 128 {
		return nil
	}
	since, _ := strconv.ParseInt(r.URL.Query().Get("since"), 10, 64)
	if last, ok := strings.CutPrefix(r.Header.Get("Last-Event-ID"), id+":"); ok {
		seq, _ := strconv.ParseInt(last, 10, 64)
		since = max(since, seq)
	}
	ctx := r.Context()
	frames := make(chan conversationStreamFrame)
	send := func(frame conversationStreamFrame) bool {
		select {
		case frames <- frame:
			return true
		case <-ctx.Done():
			return false
		}
	}
	obs.Go("gateway.follow_conversation", func() {
		defer close(frames)
		// Subscribed before the first read, so a change made while reading still wakes the wait.
		changes, stop := g.listen()
		defer func() { stop() }()
		delay := time.Second
		lastFailure := ""
		for ctx.Err() == nil {
			next, live, err := g.readConversationStream(ctx, id, node, since, send)
			since = max(next, since)
			if errors.Is(err, errConversationStreamUnsupported) {
				send(conversationStreamFrame{event: "conversation_fallback"})
				return
			}
			failure := conversationRelayFailure(err)
			if err != nil && ctx.Err() == nil && !errors.Is(err, session.ErrSessionUnavailable) && failure != lastFailure {
				_, event := obs.Start(ctx, "gateway", "relay_conversation")
				event.Set("session_id", id)
				event.Fail(err)
				event.End()
			}
			if err == nil {
				lastFailure, delay = "", time.Second
			} else {
				lastFailure = failure
			}
			if live {
				// The worker's stream ended, so it is restarting or exiting: reconnect promptly.
				select {
				case <-ctx.Done():
					return
				case <-time.After(time.Second):
				}
				continue
			}
			if err != nil && !errors.Is(err, session.ErrSessionUnavailable) {
				// Dial/HTTP outages retry with backoff; do not spin on unrelated mesh event storms.
				select {
				case <-ctx.Done():
					return
				case <-time.After(delay):
				}
				delay = min(2*delay, conversationRelayMaxDelay)
				continue
			}
			// Unavailable peers and idle chats wait for nodes/state; recovery reconnects promptly.
			if !g.awaitConversationChange(ctx, &changes, &stop) {
				return
			}
		}
	})
	return frames
}

// conversationRelayMaxDelay caps reconnect attempts while a peer gateway is down.
const conversationRelayMaxDelay = 30 * time.Second

// conversationRelayFailure groups dial/EOF weather so one outage is one diagnostic.
func conversationRelayFailure(err error) string {
	if err == nil {
		return ""
	}
	if errors.Is(err, io.EOF) || errors.Is(err, io.ErrUnexpectedEOF) {
		return "peer unreachable"
	}
	var netErr net.Error
	if errors.As(err, &netErr) {
		return "peer unreachable"
	}
	msg := err.Error()
	switch {
	case strings.Contains(msg, "connection refused"),
		strings.Contains(msg, "i/o timeout"),
		strings.Contains(msg, "network is unreachable"),
		strings.Contains(msg, "no such host"):
		return "peer unreachable"
	default:
		return msg
	}
}

// conversationRecheck bounds how long an offline chat tab goes without rereading the chat, in case
// a change produced no event (a worker endpoint file written without a state change).
const conversationRecheck = 30 * time.Second

// awaitConversationChange waits for a state or mesh change, or the recheck interval. False when ctx ends.
func (g *Gateway) awaitConversationChange(ctx context.Context, changes *<-chan eventMessage, stop *func()) bool {
	recheck := g.events.recheck
	if recheck == nil {
		timer := time.NewTimer(conversationRecheck)
		defer timer.Stop()
		recheck = timer.C
	}
	for {
		select {
		case <-ctx.Done():
			return false
		case <-recheck:
			return true
		case message, ok := <-*changes:
			if !ok { // fell behind: listen again and reread, as a reconnecting browser would
				(*stop)()
				*changes, *stop = g.listen()
				return true
			}
			if message.Topic == "nodes" || message.Topic == "state" &&
				(message.Tables == nil || slices.Contains(message.Tables, "sessions") || slices.Contains(message.Tables, "conversation_events")) {
				return true
			}
		}
	}
}

// readConversationStream sends the chat's entries after since. live reports that an upstream stream was
// open, as opposed to the stored log of a chat no worker serves.
func (g *Gateway) readConversationStream(ctx context.Context, id, node string, since int64, send func(conversationStreamFrame) bool) (next int64, live bool, err error) {
	info, err := session.StoredSession(ctx, g.store.Reader, id)
	if err == nil && (info.Transport != "acp" || !info.ArchivedAt.IsZero()) {
		return since, false, errConversationStreamUnsupported
	}
	if err != nil && !errors.Is(err, session.ErrSessionNotFound) {
		return since, false, err
	}
	local, err := g.store.NodeID(ctx)
	if err != nil {
		return since, false, err
	}
	if node == "local" {
		node = local
	}
	if info.NodeID != "" {
		node = info.NodeID
	}
	query := url.Values{"stream": {"1"}, "since": {strconv.FormatInt(since, 10)}}
	path, authorization := "/conversation", ""
	var upstream *url.URL
	var transport http.RoundTripper = network.ConversationWorkerTransport
	if node == "" || node == local {
		record, err := network.ReadWorkerRecord(g.options.Home, id)
		if err != nil {
			// A starting session can already contain prompts accepted directly by the gateway.
			entries, _, truncated, err := network.StoredConversationTail(ctx, g.store.Reader, id, since)
			if err != nil {
				return since, false, session.ErrSessionUnavailable
			}
			if truncated && !send(conversationStreamFrame{event: "conversation_truncated"}) {
				return since, false, ctx.Err()
			}
			for _, entry := range entries {
				if !send(conversationStreamFrame{event: "conversation", seq: entry.Seq, body: network.MustRawJSON(entry)}) {
					return since, false, ctx.Err()
				}
				since = entry.Seq
			}
			return since, false, nil
		}
		upstream = &url.URL{Scheme: "http", Host: record.Address}
		authorization = "Bearer " + record.Secret
	} else {
		upstream, err = g.tailnetTarget(ctx, node)
		if err != nil {
			return since, false, session.ErrSessionUnavailable
		}
		path = "/api/sessions/" + id + "/conversation"
		transport = g.RequestTransport(http.MethodGet, path)
	}
	endpoint := upstream.JoinPath(path)
	endpoint.RawQuery = query.Encode()
	request, err := http.NewRequestWithContext(ctx, http.MethodGet, endpoint.String(), nil)
	if err != nil {
		return since, false, err
	}
	request.Header.Set("Accept", "text/event-stream")
	if authorization != "" {
		request.Header.Set("Authorization", authorization)
	} else if actor, ok := session.ActorFrom(ctx); ok && (actor.Account || actor.Kind == "browser" || actor.Kind == "mcp") {
		request.Header.Set("X-Agentpack-User", actor.User)
		request.Header.Set("X-Agentpack-Incarnation", actor.Incarnation)
	}
	if trace := obs.TraceParent(ctx); trace != "" {
		request.Header.Set("traceparent", trace)
	}
	client := http.Client{Transport: transport, CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse }}
	response, err := client.Do(request)
	if err != nil {
		return since, false, err
	}
	defer response.Body.Close()
	if response.StatusCode == http.StatusNotFound || response.StatusCode == http.StatusOK && !strings.Contains(response.Header.Get("Content-Type"), "text/event-stream") {
		return since, false, errConversationStreamUnsupported
	}
	if response.StatusCode != http.StatusOK {
		return since, false, fmt.Errorf("conversation stream: HTTP %d", response.StatusCode)
	}
	for entry, err := range sse.Read(response.Body, &sse.ReadConfig{MaxEventSize: network.MaxConversationSnapshotBytes + 1024}) {
		if err != nil {
			return since, true, err
		}
		if entry.Type == "truncated" || entry.Type == "gap" {
			if !send(conversationStreamFrame{event: "conversation_" + entry.Type}) {
				return since, true, ctx.Err()
			}
			continue
		}
		if entry.Type == "derived" {
			if !send(conversationStreamFrame{event: "conversation_derived", body: json.RawMessage(entry.Data)}) {
				return since, true, ctx.Err()
			}
			continue
		}
		var seq int64
		if entry.LastEventID == "" {
			var header struct {
				Seq int64 `json:"seq"`
			}
			if json.Unmarshal([]byte(entry.Data), &header) != nil {
				continue
			}
			seq = header.Seq
		} else {
			seq, err = strconv.ParseInt(entry.LastEventID, 10, 64)
			if err != nil {
				continue
			}
		}
		if entry.Data == "" || seq <= since {
			continue
		}
		if !send(conversationStreamFrame{event: "conversation", seq: seq, body: json.RawMessage(entry.Data)}) {
			return since, true, ctx.Err()
		}
		since = seq
	}
	return since, true, nil
}
