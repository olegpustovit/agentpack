//go:build darwin || linux

package gateway

import (
	"context"
	"encoding/json"
	"fmt"
	"net/http"
	"net/http/httptest"
	"net/url"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/gateway/mesh"
	"github.com/tmaxmax/go-sse"
)

func TestRustEventRelayGoParity(t *testing.T) {
	source, _, _, base, _ := rustMeshPair(t, false)
	fixture := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		subscription, release := source.listen()
		defer release()
		w.Header().Set("Content-Type", "text/event-stream")
		fmt.Fprint(w, "data: {\"topic\":\"state\"}\n\n")
		w.(http.Flusher).Flush()
		for {
			select {
			case <-r.Context().Done():
				return
			case message := <-subscription:
				body, _ := json.Marshal(message)
				fmt.Fprintf(w, "data: %s\n\n", body)
				w.(http.Flusher).Flush()
			}
		}
	}))
	t.Cleanup(fixture.Close)
	reference := eventsGateway(nil, func(context.Context) ([]mesh.Node, error) {
		return []mesh.Node{{ID: "go-node", Name: "go"}}, nil
	}, func(context.Context, string) (*url.URL, error) { return url.Parse(fixture.URL) })
	done := make(chan struct{})
	reference.done = done
	t.Cleanup(func() { close(done) })
	changes, release := reference.subscribe()
	t.Cleanup(release)
	ctx, cancel := context.WithTimeout(t.Context(), 5*time.Second)
	t.Cleanup(cancel)
	client := &http.Client{Transport: &http.Transport{}}
	t.Cleanup(client.CloseIdleConnections)
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, base+"/api/events", nil)
	if err != nil {
		t.Fatal(err)
	}
	req.AddCookie(&http.Cookie{Name: "agentpack_session", Value: "viewer"})
	req.Header.Set("Origin", base)
	res, err := client.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	defer res.Body.Close()
	if res.StatusCode != 200 {
		t.Fatalf("Rust events: %s", res.Status)
	}
	waitGo := func(topic, node string) {
		t.Helper()
		for {
			select {
			case <-ctx.Done():
				t.Fatalf("Go missing %s from %q", topic, node)
			case change := <-changes:
				if change.Topic == "nested-fixture" {
					t.Fatal("Go relayed a nested message")
				}
				if change.Topic == topic && change.Node == node {
					return
				}
			}
		}
	}
	waitGo("nodes", "")
	waitGo("state", "go-node")
	var nodes, sent bool
	for item, err := range sse.Read(res.Body, nil) {
		if err != nil {
			t.Fatal(err)
		}
		var msg eventMessage
		if json.Unmarshal([]byte(item.Data), &msg) != nil {
			continue
		}
		if msg.Topic == "nodes" && msg.Node == "" {
			nodes = true
		}
		if nodes && msg.Topic == "state" && msg.Node == "go-node" && !sent {
			sent = true
			source.emitEvent(eventMessage{Topic: "nested-fixture", Node: "unrelated"})
			source.emitEvent(eventMessage{Topic: "direct-fixture"})
		}
		if msg.Topic == "nested-fixture" {
			t.Fatal("Rust relayed a nested message")
		}
		if msg.Topic == "direct-fixture" {
			if msg.Node != "go-node" {
				t.Fatalf("Rust event origin = %q", msg.Node)
			}
			waitGo("direct-fixture", "go-node")
			return
		}
	}
	t.Fatal("Rust node or peer events ended before the direct message")
}
