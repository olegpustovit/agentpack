package gateway

import (
	"bytes"
	"database/sql"
	"encoding/json"
	"errors"
	"io"
	"io/fs"
	"net/http"
	"path/filepath"

	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/paths"
	"github.com/olegpustovit/agentpack/internal/session"
)

func (g *Gateway) registerConfig(mux routeRegistrar) {
	buildID := g.options.UIBuildID
	if buildID == "" {
		files, _ := fs.Sub(webDist, "webdist")
		if assets, ok := g.options.Assets.(webAssetHandler); ok {
			files = assets.files
		}
		buildID = uiBuildID(files)
	}
	mux.HandleFunc("GET /api/config", func(w http.ResponseWriter, r *http.Request) {
		config := map[string]any{"ui_build_id": buildID, "conversation_events": true, "conversation_config_log": true}
		if g.localBrowserTiming(r) {
			config["debug_chat_timings"] = true
		}
		network.WriteJSON(w, config)
	})
}

func (g *Gateway) serveAgentSnapshot(w http.ResponseWriter, r *http.Request) {
	ctx := r.Context()
	query := r.URL.Query()
	owner := query.Get("owner")
	if owner == "" || owner == "local" {
		var err error
		owner, err = g.store.NodeID(ctx)
		if err != nil {
			meshReadError(w, r, err)
			return
		}
	}
	harness := query.Get("harness")
	const hasChoices = `(coalesce(json_array_length(snapshot,'$.config.configOptions'),0)>0
		OR coalesce(json_array_length(snapshot,'$.config.modes.availableModes'),0)>0)`
	var body string
	var hasOptions bool
	err := g.store.Reader.QueryRowContext(ctx, `SELECT snapshot,`+hasChoices+` FROM agent_snapshots
		WHERE node_id=? AND harness=? AND definition_root=? AND mode=? ORDER BY updated_at DESC,agent_version DESC LIMIT 1`,
		owner, harness, query.Get("definition_root"), network.CmpOr(query.Get("mode"), "default")).Scan(&body, &hasOptions)
	if !hasOptions && (err == nil || errors.Is(err, sql.ErrNoRows)) && query.Get("model_fallback") == "1" {
		// Commands belong to the exact project, even when its options come from a different one.
		fallbackErr := g.store.Reader.QueryRowContext(ctx, `SELECT json_set(?, '$.config', json_extract(snapshot,'$.config'))
			FROM agent_snapshots WHERE node_id=? AND harness=? AND `+hasChoices+`
			ORDER BY updated_at DESC,agent_version DESC LIMIT 1`, network.CmpOr(body, "{}"), owner, harness).Scan(&body)
		if !errors.Is(fallbackErr, sql.ErrNoRows) {
			err = fallbackErr
		}
	}
	if errors.Is(err, sql.ErrNoRows) {
		network.WriteJSON(w, nil)
		return
	}
	if err != nil {
		meshReadError(w, r, err)
		return
	}
	network.WriteJSON(w, json.RawMessage(body))
}

func (g *Gateway) serveWantedConfig(w http.ResponseWriter, r *http.Request) {
	ctx, id := r.Context(), r.PathValue("id")
	if record, err := g.workerRecord(ctx, id); err == nil && record.Session.EndedAt.IsZero() {
		if session.AuthorizeWrite(w, r, record.Session) {
			network.ProxyWorkerConversation(w, r, record, "/config")
		}
		return
	}
	info, err := session.StoredSession(ctx, g.store.Reader, id)
	if err != nil || !network.ValidSessionID(id) || info.Transport != "acp" {
		http.Error(w, "session unavailable", http.StatusNotFound)
		return
	}
	if !session.AuthorizeWrite(w, r, info) {
		return
	}
	if info.ConversationState != "starting" && info.EndedAt.IsZero() {
		http.Error(w, "session unavailable", http.StatusNotFound)
		return
	}
	var input network.ConfigSelection
	if !network.ReadJSON(w, r, &input) {
		return
	}
	if !input.Valid() {
		http.Error(w, "valid key and value are required", http.StatusBadRequest)
		return
	}
	directory := filepath.Join(g.options.Home, "network", "sessions", id)
	if err := paths.EnsurePrivateDirectory(directory); err != nil {
		network.ConfigWriteError(w, r, err)
		return
	}
	lock, err := network.LockPromptHandoff(ctx, directory)
	if err != nil {
		network.ConfigWriteError(w, r, err)
		return
	}
	if record, err := g.workerRecord(ctx, id); err == nil && record.Session.EndedAt.IsZero() {
		_ = lock.Close()
		r.Body = io.NopCloser(bytes.NewReader(network.MustRawJSON(input)))
		if session.AuthorizeWrite(w, r, record.Session) {
			network.ProxyWorkerConversation(w, r, record, "/config")
		}
		return
	}
	defer lock.Close()
	if err := network.SaveWantedConfig(ctx, g.store.DB, id, input, true); err != nil {
		network.ConfigWriteError(w, r, err)
		return
	}
	network.WriteJSON(w, map[string]bool{"accepted": true})
}
