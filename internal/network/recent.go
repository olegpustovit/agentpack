package network

import (
	"context"
	"database/sql"
	"encoding/json"
	"path/filepath"
	"strings"

	"github.com/olegpustovit/agentpack/internal/paths"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state"
)

func Recent(home string) ([]session.SessionInfo, error) {
	store, err := state.Open(home)
	if err != nil {
		return nil, err
	}
	defer store.Close()
	return RecentIn(context.Background(), store.Reader)
}

// NotCrewTurnChat keeps crew turn chats, which live in agent workspaces, out of folder and chat lists.
const NotCrewTurnChat = " AND coalesce(json_extract(nullif(crew_link,''),'$.turn_chat'),0)=0"

// RecentIn reads recent launches from an open store; the gateway passes its own.
func RecentIn(ctx context.Context, db *sql.DB) ([]session.SessionInfo, error) {
	entries, err := session.QuerySessions(ctx, db, `SELECT `+session.SessionColumns+` FROM (
        SELECT *,row_number() OVER (PARTITION BY directory,harness,mode ORDER BY last_used DESC,id DESC) AS rank
        FROM sessions WHERE node_id=`+state.LocalNodeSQL+` AND hidden=0 AND transport<>'shell' AND directory<>''`+NotCrewTurnChat+`
    ) WHERE rank=1 ORDER BY last_used DESC,id DESC LIMIT 100`)
	for i := range entries {
		entries[i].ID = ""
		entries[i].State = session.TerminalState{}
	}
	return entries, err
}

type RecentFolder struct {
	session.SessionInfo
	Available         bool   `json:"available"`
	UnavailableReason string `json:"unavailable_reason,omitempty"`
	DetailsDeferred   bool   `json:"details_deferred,omitempty"`
}

func (folder *RecentFolder) CheckAvailability(explicit bool) {
	if !explicit && paths.RequiresUserAccess(folder.Directory) {
		// Keep the saved folder selectable. Actions still validate its current identity.
		folder.DetailsDeferred = true
		folder.Available = folder.FolderID != ""
		if !folder.Available {
			folder.UnavailableReason = "Open the folder to check availability"
		}
		return
	}
	identity, err := FolderIdentity(folder.Directory)
	switch {
	case err != nil:
		folder.UnavailableReason = "Folder is missing or inaccessible"
	case !SameFolder(folder.FolderID, identity):
		folder.UnavailableReason = "Folder changed since its last local launch"
	default:
		folder.Available = true
	}
}

func RecentFolders(recent []session.SessionInfo) []RecentFolder {
	folders := make([]RecentFolder, 0, len(recent))
	for _, entry := range recent {
		folder := RecentFolder{SessionInfo: entry}
		folder.CheckAvailability(false)
		folders = append(folders, folder)
	}
	return folders
}

func ForgetRecent(ctx context.Context, store *state.Store, info session.SessionInfo) error {
	return forgetRecents(ctx, store.DB, []string{filepath.Clean(info.Directory)}, info.Harness, info.Mode)
}

const forgottenCheckoutPrefix = "forgotten_checkout:"

// ForgetCheckout records the explicit forget even when no session was launched at the checkout root.
func ForgetCheckout(ctx context.Context, store *state.Store, root string, directories []string) error {
	return state.Transaction(ctx, store.DB, func(tx *sql.Tx) error {
		if err := forgetRecents(ctx, tx, directories, "", ""); err != nil {
			return err
		}
		_, err := tx.ExecContext(ctx, `INSERT OR IGNORE INTO node_settings(node_id,key) VALUES (`+state.LocalNodeSQL+`,?)`, forgottenCheckoutPrefix+root)
		return err
	})
}

func forgetRecents(ctx context.Context, db interface {
	ExecContext(context.Context, string, ...any) (sql.Result, error)
}, directories []string, harness, mode string) error {
	encoded, err := json.Marshal(directories)
	if err != nil {
		return err
	}
	_, err = db.ExecContext(ctx, `UPDATE sessions SET hidden=1 WHERE node_id=`+state.LocalNodeSQL+` AND directory IN (SELECT value FROM json_each(?))
        AND (?='' OR harness=?) AND (?='' OR mode=?)`,
		string(encoded), harness, harness, mode, mode)
	return err
}

func ForgottenCheckouts(ctx context.Context, db *sql.DB) (map[string]bool, error) {
	rows, err := db.QueryContext(ctx, `SELECT key FROM node_settings WHERE node_id=`+state.LocalNodeSQL+` AND key GLOB ?`, forgottenCheckoutPrefix+"*")
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	forgotten := map[string]bool{}
	for rows.Next() {
		var key string
		if err := rows.Scan(&key); err != nil {
			return nil, err
		}
		forgotten[strings.TrimPrefix(key, forgottenCheckoutPrefix)] = true
	}
	return forgotten, rows.Err()
}

func rememberCheckout(ctx context.Context, store *state.Store, git string, info session.SessionInfo) error {
	forgotten, err := ForgottenCheckouts(ctx, store.Reader)
	if err != nil || len(forgotten) == 0 {
		return err
	}
	directory, err := filepath.EvalSymlinks(info.Directory)
	if err != nil {
		return nil
	}
	root := directory
	for !forgotten[root] {
		parent := filepath.Dir(root)
		if parent == root {
			return nil
		}
		root = parent
	}
	if root != directory {
		top := projectGitLine(ctx, git, directory, "rev-parse", "--show-toplevel")
		if real, err := filepath.EvalSymlinks(top); top == "" || err != nil || real != root {
			return nil
		}
	}
	// If Forget committed after the launch was recorded, it wins and hides this session.
	_, err = store.DB.ExecContext(ctx, `DELETE FROM node_settings WHERE node_id=`+state.LocalNodeSQL+` AND key=?
		AND EXISTS (SELECT 1 FROM sessions WHERE id=? AND node_id=`+state.LocalNodeSQL+` AND hidden=0)`, forgottenCheckoutPrefix+root, info.ID)
	return err
}

// SameFolder reports whether a recorded folder identity is the folder's current one.
func SameFolder(stored, current string) bool {
	return current != "" && stored == current
}
