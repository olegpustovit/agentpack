package gateway

import (
	"context"
	"crypto/sha256"
	"encoding/hex"
	"errors"
	"io"
	"net/http"
	"net/url"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"time"

	"github.com/olegpustovit/agentpack/internal/gateway/mesh"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state"
)

func sessionBlobDir(home, id string) (string, error) {
	if !strings.HasPrefix(id, "session-") || !network.ValidPeerSessionID(id) {
		return "", errors.New("invalid blob session")
	}
	return filepath.Join(home, "network", "sessions", id), nil
}

func (g *Gateway) fetchBlob(ctx context.Context, id, sha, node string, targetFor func(context.Context, string) (*url.URL, error)) ([]byte, error) {
	dir, err := sessionBlobDir(g.options.Home, id)
	if err != nil {
		return nil, err
	}
	sha, err = network.ValidateBlobSHA(sha)
	if err != nil {
		return nil, err
	}
	data, err := network.ReadSessionBlob(dir, sha)
	if err == nil {
		if err := network.AdvertiseBlob(ctx, g.store, id, sha, int64(len(data))); err != nil {
			return nil, err
		}
		return data, nil
	}
	if !errors.Is(err, os.ErrNotExist) {
		return nil, err
	}
	ownSession, err := g.store.Archive().LocalBlobSession(ctx, sha)
	if err != nil {
		return nil, err
	}
	if ownSession != "" && ownSession != id {
		_, allowed, err := g.crewBlobActor(ctx, ownSession)
		if err != nil {
			return nil, err
		}
		if ownDir, err := sessionBlobDir(g.options.Home, ownSession); err == nil && allowed {
			if data, err := network.ReadSessionBlob(ownDir, sha); err == nil {
				if _, err := network.StoreSessionBlob(dir, data); err != nil {
					return nil, err
				}
				if err := network.AdvertiseBlob(ctx, g.store, id, sha, int64(len(data))); err != nil {
					return nil, err
				}
				return data, nil
			}
		}
	}
	locations, err := g.store.Archive().BlobHolders(ctx, sha, id)
	if err != nil {
		return nil, err
	}
	// Live updates can reach the browser before their blob locations or session row replicate.
	if info, ok := sessionRow(ctx, id); ok {
		node = info.NodeID
	}
	if node != "" {
		holder := state.BlobHolder{Node: node, Session: id}
		if !slices.Contains(locations, holder) {
			locations = append(locations, holder)
		}
	}
	lastErr := error(os.ErrNotExist)
	for _, item := range locations {
		if !g.peer(item.Node).Mesh {
			continue
		}
		if _, err := sessionBlobDir(g.options.Home, item.Session); err != nil {
			continue
		}
		target, err := targetFor(ctx, item.Node)
		if err != nil {
			lastErr = err
			continue
		}
		request, err := http.NewRequestWithContext(ctx, http.MethodGet, target.JoinPath("/api/sessions/"+item.Session+"/blobs/"+sha).String(), nil)
		if err != nil {
			lastErr = err
			continue
		}
		actor, allowed, err := g.crewBlobActor(ctx, item.Session)
		if err != nil {
			return nil, err
		}
		if !allowed {
			continue
		}
		if actor.Incarnation != "" {
			request.Header.Set("X-Agentpack-User", actor.User)
			request.Header.Set("X-Agentpack-Incarnation", actor.Incarnation)
		}
		request.Header.Set("traceparent", obs.TraceParent(ctx))
		client := &http.Client{Timeout: 10 * time.Second, Transport: mesh.Transport, CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse }}
		response, err := client.Do(request)
		if err != nil {
			lastErr = errors.New("blob peer unreachable")
			continue
		}
		if response.StatusCode != http.StatusOK {
			response.Body.Close()
			continue
		}
		data, err := io.ReadAll(io.LimitReader(response.Body, network.MaxBlobBytes+1))
		response.Body.Close()
		if err != nil {
			lastErr = err
			continue
		}
		sum := sha256.Sum256(data)
		if len(data) > network.MaxBlobBytes || hex.EncodeToString(sum[:]) != sha {
			lastErr = network.ErrBlobIntegrity
			if event := obs.From(ctx); event != nil {
				event.Fail(lastErr)
			}
			continue
		}
		if _, err := network.StoreSessionBlob(dir, data); err != nil {
			return nil, err
		}
		if err := network.AdvertiseBlob(ctx, g.store, id, sha, int64(len(data))); err != nil {
			return nil, err
		}
		return data, nil
	}
	return nil, lastErr
}

// A content-addressed copy can live under a different session than the requested blob.
func (g *Gateway) crewBlobActor(ctx context.Context, id string) (session.Actor, bool, error) {
	actor, request := session.ActorFrom(ctx)
	info, ok := sessionRow(ctx, id)
	if !ok {
		var err error
		info, err = session.StoredSession(ctx, g.store.Reader, id)
		if errors.Is(err, session.ErrSessionNotFound) {
			return session.Actor{}, true, nil
		}
		if err != nil {
			return session.Actor{}, false, err
		}
	}
	if !info.IsAccountPrivate() {
		return session.Actor{}, true, nil
	}
	if !request && info.StartedBy != nil {
		// Archive maintenance has no viewer. Peer ingress still verifies the account incarnation.
		actor = *info.StartedBy
	}
	return actor, info.CanRead(actor), nil
}

func (g *Gateway) serveBlob(w http.ResponseWriter, r *http.Request) {
	id, sha := r.PathValue("id"), r.PathValue("sha")
	dir, err := sessionBlobDir(g.options.Home, id)
	if err != nil {
		http.Error(w, "blob not found", http.StatusNotFound)
		return
	}
	sha, err = network.ValidateBlobSHA(sha)
	if err != nil {
		http.Error(w, "blob not found", http.StatusNotFound)
		return
	}
	var data []byte
	peer, _ := r.Context().Value(replicaPeerKey{}).(string)
	if peer != "" {
		if !g.peer(peer).Mesh {
			http.Error(w, "blob transfer requires mesh enrollment", http.StatusForbidden)
			return
		}
		data, err = network.ReadSessionBlob(dir, sha)
	} else {
		data, err = g.fetchBlob(r.Context(), id, sha, r.URL.Query().Get("node"), g.tailnetTarget)
	}
	if err != nil {
		status := http.StatusServiceUnavailable
		if errors.Is(err, os.ErrNotExist) {
			status = http.StatusNotFound
		}
		if errors.Is(err, network.ErrBlobIntegrity) {
			status = http.StatusConflict
		}
		if event := obs.From(r.Context()); event != nil && status != http.StatusNotFound {
			event.Fail(err)
		}
		http.Error(w, "blob unavailable", status)
		return
	}
	if peer == "" && wantsRichHTML(r) {
		if !network.ValidRichHTML(data) {
			http.Error(w, "invalid HTML blob", http.StatusUnsupportedMediaType)
			return
		}
		writeRichHTML(w, data)
		return
	}
	network.WriteSessionBlob(w, data)
}

type blobHeldKey struct {
	path    string
	size    int64
	modTime time.Time
}

// blobHeld reports whether this node stores bytes matching sha for the session. A verified file is
// remembered while its size and modification time hold, so repeated checks do not rehash it.
func (g *Gateway) blobHeld(id, sha string) (bool, error) {
	dir, err := sessionBlobDir(g.options.Home, id)
	if err != nil {
		return false, nil
	}
	info, err := os.Lstat(filepath.Join(dir, "blobs", sha))
	if errors.Is(err, os.ErrNotExist) {
		return false, nil
	}
	if err != nil {
		return false, err
	}
	key := blobHeldKey{filepath.Join(dir, "blobs", sha), info.Size(), info.ModTime()}
	if _, ok := g.heldBlobs.Load(key); ok {
		return true, nil
	}
	if _, err := network.ReadSessionBlob(dir, sha); errors.Is(err, os.ErrNotExist) || errors.Is(err, network.ErrBlobIntegrity) {
		return false, nil
	} else if err != nil {
		return false, err
	}
	g.heldBlobs.Store(key, true)
	return true, nil
}

// serveBlobHeld answers a peer's attachment check without sending the bytes; it never fetches.
func (g *Gateway) serveBlobHeld(w http.ResponseWriter, r *http.Request) {
	sha, err := network.ValidateBlobSHA(r.PathValue("sha"))
	if err != nil {
		http.Error(w, "blob not found", http.StatusNotFound)
		return
	}
	held, err := g.blobHeld(r.PathValue("id"), sha)
	if err != nil {
		fail(w, r, err)
		return
	}
	network.WriteJSON(w, map[string]bool{"held": held})
}

func (g *Gateway) uploadConversationBlob(w http.ResponseWriter, r *http.Request) {
	id := r.PathValue("id")
	info, ok := sessionRow(r.Context(), id)
	// A starting chat, or a stopped one that its next message will resume, has no worker to hold the upload.
	if ok && info.Transport == "acp" && info.ArchivedAt.IsZero() && (!info.EndedAt.IsZero() || info.ConversationState == "starting") {
		if !session.AuthorizeWrite(w, r, info) {
			return
		}
		dir, err := sessionBlobDir(g.options.Home, id)
		if err != nil {
			fail(w, r, err)
			return
		}
		network.UploadSessionBlob(w, r, dir, g.store)
		return
	}
	g.forwardToWorker("/blobs")(w, r)
}
