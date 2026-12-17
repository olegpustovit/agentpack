package gateway

import (
	"context"
	"crypto/rand"
	"database/sql"
	"errors"
	"fmt"
	"io/fs"
	"net/http"
	"path/filepath"
	"strings"

	"github.com/olegpustovit/agentpack/internal/gateway/crew"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/paths"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state"
)

func (g *Gateway) ServePrompt(w http.ResponseWriter, r *http.Request) {
	ctx, id := r.Context(), r.PathValue("id")
	suffix := "/prompt"
	if strings.HasSuffix(r.URL.Path, "/images") {
		suffix = "/prompt/images"
	}
	readPrompt := func(info session.SessionInfo) (network.QueuedPrompt, bool) {
		item, ok := network.ReadForwardablePrompt(w, r)
		if actor, found := session.ActorFrom(ctx); ok && found {
			g.noteNamedSecrets(ctx, actor, info, item.Input.Text)
			// The worker proxy reads them from the request; a prompt queued here carries them itself.
			if item.Input.Mentions = crew.PromptMentions(ctx, g.store, actor, info, item.Input.Text); len(item.Input.Mentions) > 0 {
				r = r.WithContext(network.WithPromptMentions(r.Context(), item.Input.Mentions))
			}
		}
		return item, ok
	}

	record, workerErr := g.workerRecord(ctx, id)
	if workerErr == nil {
		if session.AuthorizeWrite(w, r, record.Session) {
			if _, ok := readPrompt(record.Session); ok {
				network.ProxyWorkerConversation(w, r, record, suffix)
			}
		}
		return
	}
	info, err := session.StoredSession(ctx, g.store.Reader, id)
	if err != nil || info.Transport != "acp" || !network.ValidSessionID(id) {
		http.Error(w, "session unavailable", http.StatusNotFound)
		return
	}
	if !session.AuthorizeWrite(w, r, info) {
		return
	}
	if !errors.Is(workerErr, fs.ErrNotExist) {
		promptQueueError(w, r, "could not read the chat's worker record", workerErr)
		return
	}
	if info.EndedAt.IsZero() && info.ConversationState != "starting" {
		http.Error(w, "session unavailable", http.StatusNotFound)
		return
	}
	item, ok := readPrompt(info)
	if !ok {
		return
	}
	item.Input.From = network.PromptFromContext(ctx)
	directory := filepath.Join(g.options.Home, "network", "sessions", id)
	if err := paths.EnsurePrivateDirectory(directory); err != nil {
		promptQueueError(w, r, "could not access chat storage", err)
		return
	}
	lock, err := network.LockPromptHandoff(ctx, directory)
	if err != nil {
		promptQueueError(w, r, "could not lock the prompt queue", err)
		return
	}
	record, workerErr = g.workerRecord(ctx, id)
	if workerErr == nil {
		_ = lock.Close()
		if session.AuthorizeWrite(w, r, record.Session) {
			network.ProxyWorkerConversation(w, r, record, suffix)
		}
		return
	}
	defer lock.Close()
	if !errors.Is(workerErr, fs.ErrNotExist) {
		promptQueueError(w, r, "could not read the chat's worker record", workerErr)
		return
	}
	if item.ID == "" {
		item.ID = rand.Text()
		item.Input.QueueID = item.ID
	}
	store := g.store
	seen, err := network.StoredPromptID(ctx, store, id, item.ID)
	if err != nil {
		promptQueueError(w, r, "could not check whether the prompt was queued", err)
		return
	}
	if seen {
		network.WritePromptAccepted(w, item.ID)
		return
	}
	if !info.EndedAt.IsZero() {
		_, err := g.resumeSession(ctx, id, "", "")
		switch {
		case errors.Is(err, errResumeConflict): // another message claimed it first
		case errors.Is(err, errNotResumable), errors.Is(err, errUnknownFolder):
			http.Error(w, err.Error(), http.StatusBadRequest)
			return
		case err != nil:
			promptQueueError(w, r, "could not resume the chat to queue the prompt", err)
			return
		}
	}
	err = state.Transaction(ctx, store.DB, func(tx *sql.Tx) error {
		return network.AppendStartingPrompt(ctx, tx, id, item)
	})
	if errors.Is(err, sql.ErrNoRows) {
		http.Error(w, "session unavailable", http.StatusConflict)
		return
	}
	if err != nil {
		promptQueueError(w, r, "could not save the prompt to the queue", err)
		return
	}

	network.WritePromptAccepted(w, item.ID)
}

// RemoveStartingPrompt drops a prompt queued while its chat was still starting, as the worker
// would ("removed"), so the worker it starts never sends it. False when there was nothing to drop
// here: the worker took over, or the chat is not starting.
func (g *Gateway) RemoveStartingPrompt(ctx context.Context, id, queueID string) (bool, error) {
	directory := filepath.Join(g.options.Home, "network", "sessions", id)
	if err := paths.EnsurePrivateDirectory(directory); err != nil {
		return false, err
	}
	lock, err := network.LockPromptHandoff(ctx, directory)
	if err != nil {
		return false, err
	}
	defer lock.Close()
	if _, err := g.workerRecord(ctx, id); err == nil {
		return false, nil
	}
	err = state.Transaction(ctx, g.store.DB, func(tx *sql.Tx) error {
		return network.AppendRemovedStartingPrompt(ctx, tx, id, queueID)
	})
	if errors.Is(err, sql.ErrNoRows) {
		return false, nil
	}
	return err == nil, err
}

func promptQueueError(w http.ResponseWriter, r *http.Request, message string, err error) {
	if event := obs.From(r.Context()); event != nil {
		event.Fail(fmt.Errorf("%s: %w", message, err))
	}
	http.Error(w, message, http.StatusServiceUnavailable)
}
