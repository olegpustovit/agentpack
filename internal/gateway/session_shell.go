package gateway

import (
	"errors"
	"net/http"
	"os"
	"path/filepath"

	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state"
)

func (g *Gateway) startShell(w http.ResponseWriter, r *http.Request, actor session.Actor, input chatStartRequest) {
	ctx := r.Context()
	node, err := g.store.NodeID(ctx)
	if err != nil {
		writeSessionStart(w, r, session.SessionInfo{}, err)
		return
	}
	info := session.SessionInfo{NodeID: node, Reachable: true, Transport: "shell", Harness: "shell", ParentID: input.ParentID, Name: input.Name, StartedBy: &actor}
	if input.ParentID != "" {
		parent, err := session.StoredSession(ctx, g.store.Reader, input.ParentID)
		if errors.Is(err, session.ErrSessionNotFound) {
			http.Error(w, "chat not found", http.StatusNotFound)
			return
		}
		if err != nil {
			meshReadError(w, r, err)
			return
		}
		if parent.Transport != "acp" || parent.NodeID != node {
			http.Error(w, "choose a chat on this machine", http.StatusBadRequest)
			return
		}
		if !session.AuthorizeWrite(w, r, parent) {
			return
		}
		switch input.Place {
		case "", "chat":
			if err := g.restoreSessionWorktree(ctx, parent); err != nil {
				writeSessionStart(w, r, session.SessionInfo{}, err)
				return
			}
			info.Directory, info.WorktreeOf = parent.Directory, parent.WorktreeOf
			if identity, err := network.FolderIdentity(info.Directory); err != nil || !network.SameFolder(parent.FolderID, identity) {
				badRequest(w, "the chat folder has changed")
				return
			}
		case "main":
			info.Directory = network.CmpOr(parent.WorktreeOf, parent.Directory)
		case "home":
			info.Directory, err = os.UserHomeDir()
			info.Title = "Home"
		default:
			badRequest(w, "choose the chat, main or home folder")
			return
		}
	} else {
		if !g.requireOwner(w, r) {
			return
		}
		info.Directory = input.Directory
		if input.Place == "home" {
			info.Directory, err = os.UserHomeDir()
			info.Title = "Home"
		}
	}
	if err == nil && !filepath.IsAbs(info.Directory) {
		badRequest(w, "folder must be absolute")
		return
	}
	if err == nil {
		info.Directory = filepath.Clean(info.Directory)
		info, err = g.launchSession(ctx, info, "")
	}
	writeSessionStart(w, r, info, err)
}

func (g *Gateway) serveChatShells(w http.ResponseWriter, r *http.Request) {
	ctx := r.Context()
	parent, err := session.StoredSession(ctx, g.store.Reader, r.PathValue("id"))
	if errors.Is(err, session.ErrSessionNotFound) {
		http.Error(w, "chat not found", http.StatusNotFound)
		return
	}
	if err != nil {
		meshReadError(w, r, err)
		return
	}
	if parent.Transport != "acp" {
		http.Error(w, "chat not found", http.StatusNotFound)
		return
	}
	if !session.AuthorizeWrite(w, r, parent) {
		return
	}
	rows, err := session.QuerySessions(ctx, g.store.Reader, "SELECT "+session.SessionColumns+
		" FROM sessions WHERE transport='shell' AND parent_id=? AND node_id=? AND hidden=0 AND ended_at=0 ORDER BY started_at,id", parent.ID, parent.NodeID)
	if err != nil {
		meshReadError(w, r, err)
		return
	}
	for i := range rows {
		rows[i] = publicSession(rows[i])
	}
	network.WriteJSON(w, rows)
}

// Detaching moves the existing PTY into the session list without changing the worker or its owner.
func (g *Gateway) detachShell(w http.ResponseWriter, r *http.Request) {
	ctx := r.Context()
	id := r.PathValue("id")
	if !g.authorizeACPWriteByID(w, r, id) {
		return
	}
	result, err := g.store.DB.ExecContext(ctx, "UPDATE sessions SET parent_id='' WHERE id=? AND transport='shell' AND ended_at=0 AND node_id="+state.LocalNodeSQL, id)
	if err == nil {
		var changed int64
		changed, err = result.RowsAffected()
		if err == nil && changed == 0 {
			http.Error(w, "terminal has ended", http.StatusConflict)
			return
		}
	}
	if err != nil {
		meshReadError(w, r, err)
		return
	}
	network.WriteJSON(w, map[string]bool{"detached": true})
}
