package gateway

import (
	"context"
	"crypto/sha256"
	"database/sql"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"io/fs"
	"net/http"
	"net/url"
	"os"
	"path/filepath"
	"slices"
	"strings"

	"github.com/gofrs/flock"

	"github.com/olegpustovit/agentpack/internal/gateway/mesh"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/state"
)

func archiveBlobRefs(body string) ([]string, error) {
	var kind struct {
		Kind string `json:"kind"`
	}
	data := []byte(body)
	if err := json.Unmarshal(data, &kind); err != nil {
		return nil, err
	}
	var blobs []string
	switch kind.Kind {
	case "prompt", "user_prompt", "user_message_chunk", "agent_message_chunk", "rich_block":
		type attachment struct {
			Blob string `json:"blob"`
		}
		var entry struct {
			Payload struct {
				Image    *attachment     `json:"image"`
				Images   []attachment    `json:"images"`
				Resource *attachment     `json:"resource_link"`
				HTML     json.RawMessage `json:"html"`
			} `json:"payload"`
		}
		if err := json.Unmarshal(data, &entry); err != nil {
			return nil, err
		}
		if entry.Payload.Image != nil {
			blobs = append(blobs, entry.Payload.Image.Blob)
		}
		if kind.Kind == "rich_block" && len(entry.Payload.HTML) != 0 {
			var html *attachment
			if err := json.Unmarshal(entry.Payload.HTML, &html); err != nil {
				return nil, err
			}
			if html != nil {
				blobs = append(blobs, html.Blob)
			}
		}
		for _, image := range entry.Payload.Images {
			blobs = append(blobs, image.Blob)
		}
		if resource := entry.Payload.Resource; resource != nil && (resource.Blob != "" || kind.Kind == "prompt" || kind.Kind == "user_prompt") {
			blobs = append(blobs, resource.Blob)
		}
	case "tool_call", "tool_call_update":
		var entry struct {
			Payload struct {
				Content []struct {
					Type    string `json:"type"`
					Content struct {
						Type string `json:"type"`
						Blob string `json:"blob"`
					} `json:"content"`
				} `json:"content"`
			} `json:"payload"`
		}
		if err := json.Unmarshal(data, &entry); err != nil {
			return nil, err
		}
		for _, block := range entry.Payload.Content {
			if block.Type == "content" && block.Content.Type == "image" && block.Content.Blob != "" {
				blobs = append(blobs, block.Content.Blob)
			}
		}
	}
	for i, blob := range blobs {
		if !strings.HasPrefix(blob, "sha256:") {
			return nil, errors.New("invalid archived blob reference")
		}
		sha, err := network.ValidateBlobSHA(strings.TrimPrefix(blob, "sha256:"))
		if err != nil {
			return nil, err
		}
		blobs[i] = sha
	}
	slices.Sort(blobs)
	return slices.Compact(blobs), nil
}

func (g *Gateway) prepareArchiveBlobs(ctx context.Context, rows *sql.Rows, targetFor func(context.Context, string) (*url.URL, error)) error {
	pending := map[string]map[string]bool{}
	for rows.Next() {
		var id, body string
		if err := rows.Scan(&id, &body); err != nil {
			rows.Close()
			return err
		}
		refs, err := archiveBlobRefs(body)
		if err != nil {
			rows.Close()
			return err
		}
		for _, sha := range refs {
			if pending[id] == nil {
				pending[id] = map[string]bool{}
			}
			pending[id][sha] = true
		}
	}
	if err := errors.Join(rows.Err(), rows.Close()); err != nil {
		return err
	}
	for id, refs := range pending {
		for sha := range refs {
			if _, err := g.fetchBlob(ctx, id, sha, "", targetFor); err != nil {
				return err
			}
			if err := g.store.Archive().KeepBlob(ctx, id, sha); err != nil {
				return err
			}
		}
	}
	return nil
}

func (g *Gateway) prepareArchiveSession(ctx context.Context, id string, targetFor func(context.Context, string) (*url.URL, error)) error {
	rows, err := g.store.Reader.QueryContext(ctx, "SELECT session_id,body FROM conversation_events WHERE session_id=?", id)
	if err != nil {
		return err
	}
	return g.prepareArchiveBlobs(ctx, rows, targetFor)
}

func (g *Gateway) drainArchiveEdits(ctx context.Context, targetFor func(context.Context, string) (*url.URL, error)) error {
	g.archiveMu.Lock()
	defer g.archiveMu.Unlock()
	local, err := g.store.NodeID(ctx)
	if err != nil {
		return err
	}
	roles, err := g.store.Main(ctx)
	if err != nil || roles.MainNode != local || roles.ArchiveNode != local {
		return err
	}
	rows, err := g.store.Reader.QueryContext(ctx, `SELECT json_extract(a.edit,'$.session'),a.body FROM archive_edits a
 JOIN sessions s ON s.id=json_extract(a.edit,'$.session') WHERE s.archived_at>0 AND a.body<>''`)
	if err != nil {
		return err
	}
	if err := g.prepareArchiveBlobs(ctx, rows, targetFor); err != nil {
		return err
	}
	return g.store.DrainArchiveEdits(ctx)
}

// PrepareArchive verifies copied attachments, fetching missing ones through the local gateway when it is running.
func PrepareArchive(ctx context.Context, store *state.Store, home string) (result error) {
	if err := state.VerifyArchive(home); err != nil {
		return err
	}
	archive, err := state.ReadArchive(home)
	if err != nil {
		return err
	}
	defer func() { result = errors.Join(result, archive.Close()) }()
	rows, err := archive.QueryContext(ctx, `SELECT session_id,body FROM conversation_events
 WHERE json_extract(body,'$.kind') IN ('prompt','user_prompt','user_message_chunk','agent_message_chunk','rich_block','tool_call','tool_call_update')`)
	if err != nil {
		return err
	}
	defer rows.Close()
	for rows.Next() {
		var id, body string
		if err := rows.Scan(&id, &body); err != nil {
			return err
		}
		refs, err := archiveBlobRefs(body)
		if err != nil {
			return err
		}
		for _, sha := range refs {
			dir, err := sessionBlobDir(home, id)
			if err != nil {
				return err
			}
			data, err := network.ReadSessionBlob(dir, sha)
			if err != nil && !errors.Is(err, os.ErrNotExist) {
				return err
			}
			// The existing endpoint checks the SHA and stores the file before responding.
			if errors.Is(err, os.ErrNotExist) {
				if err := NodeRequestStream(ctx, home, http.MethodGet, "/api/sessions/"+id+"/blobs/"+sha, io.Discard, network.MaxBlobBytes); err != nil {
					return fmt.Errorf("archive attachment unavailable; copy network/sessions/<session>/blobs too, or start both gateways to fetch it: %w", err)
				}
				data, err = network.ReadSessionBlob(dir, sha)
				if err != nil {
					return err
				}
			}
			if err := network.AdvertiseBlob(ctx, store, id, sha, int64(len(data))); err != nil {
				return err
			}
			if err := store.Archive().KeepBlob(ctx, id, sha); err != nil {
				return err
			}
		}
	}
	return rows.Err()
}

func (g *Gateway) cleanupArchivedBlobs(ctx context.Context, targetFor func(context.Context, string) (*url.URL, error)) error {
	g.archiveMu.Lock()
	defer g.archiveMu.Unlock()
	roles, err := g.store.Main(ctx)
	if err != nil {
		return err
	}
	local, err := g.store.NodeID(ctx)
	if err != nil {
		return err
	}
	if roles.MainNode == "" || roles.MainNode != roles.ArchiveNode || roles.MainNode == local {
		return nil
	}
	rows, err := g.store.Reader.QueryContext(ctx, `SELECT s.id,s.archived_seq FROM sessions s
 LEFT JOIN archive_cleanup c ON c.session_id=s.id
 WHERE s.archived_at>0 AND s.archived_seq=s.last_seq AND (c.archived_seq IS NULL OR c.archived_seq<s.archived_seq)`)
	if err != nil {
		return err
	}
	type session struct {
		id  string
		seq int64
	}
	var sessions []session
	for rows.Next() {
		var s session
		if err := rows.Scan(&s.id, &s.seq); err != nil {
			rows.Close()
			return err
		}
		sessions = append(sessions, s)
	}
	if err := errors.Join(rows.Err(), rows.Close()); err != nil {
		return err
	}
	for _, s := range sessions {
		dir, err := sessionBlobDir(g.options.Home, s.id)
		if err != nil {
			return err
		}
		refs, err := archiveSessionRefs(ctx, g.store.Reader, s.id)
		if err != nil {
			return err
		}
		var localFiles bool
		if info, err := os.Lstat(filepath.Join(dir, "blobs")); err == nil {
			if !info.IsDir() {
				return errors.New("invalid archived blob directory")
			}
			localFiles = true
		} else if !errors.Is(err, os.ErrNotExist) {
			return err
		}
		for _, sha := range refs {
			if !localFiles {
				break
			}
			// A stale location alone is insufficient proof that Main still has the bytes.
			if !g.peer(roles.MainNode).Mesh {
				return errors.New("archive Main is unavailable for attachment verification")
			}
			target, err := targetFor(ctx, roles.MainNode)
			if err != nil {
				return err
			}
			if err := mainHoldsBlob(ctx, target, s.id, sha); err != nil {
				return err
			}
		}
		committed := false
		if err := state.Transaction(ctx, g.store.DB, func(tx *sql.Tx) error {
			var eligible bool
			if err := tx.QueryRowContext(ctx, `SELECT EXISTS(SELECT 1 FROM sessions WHERE id=? AND archived_at>0 AND archived_seq=? AND last_seq=archived_seq)
 AND coalesce((SELECT value FROM mesh_settings WHERE key='main_node'),'')=?
 AND coalesce((SELECT value FROM mesh_settings WHERE key='archive_node'),'')=?`, s.id, s.seq, roles.MainNode, roles.MainNode).Scan(&eligible); err != nil {
				return err
			}
			if !eligible {
				return nil
			}
			current, err := archiveSessionRefs(ctx, tx, s.id)
			if err != nil {
				return err
			}
			if !slices.Equal(current, refs) {
				return nil
			}
			if _, err := tx.ExecContext(ctx, "DELETE FROM blob_locations WHERE node_id=? AND session_id=?", local, s.id); err != nil {
				return err
			}
			committed = true
			return nil
		}); err != nil {
			return err
		}
		if committed {
			if err := removeArchivedBlobFiles(dir); err != nil {
				return err
			}
			if err := g.store.Archive().NoteCleanup(ctx, s.id, s.seq); err != nil {
				return err
			}
		}
	}
	return nil
}

// mainHoldsBlob asks Main whether it stores a verified copy, and fetches the bytes to check them
// itself only from a Main that predates the held route.
func mainHoldsBlob(ctx context.Context, target *url.URL, id, sha string) error {
	client := &http.Client{Transport: mesh.Transport, Timeout: network.WorkerRequestTimeout(http.MethodGet, "/blobs/"), CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse }}
	get := func(path string) (*http.Response, error) {
		request, err := http.NewRequestWithContext(ctx, http.MethodGet, target.JoinPath(path).String(), nil)
		if err != nil {
			return nil, err
		}
		request.Header.Set("traceparent", obs.TraceParent(ctx))
		response, err := client.Do(request)
		if err != nil {
			return nil, errors.New("archive Main is unreachable for attachment verification")
		}
		return response, nil
	}
	unverified := errors.New("archive Main attachment copy could not be verified")
	path := "/api/sessions/" + id + "/blobs/" + sha
	response, err := get(path + "/held")
	if err != nil {
		return err
	}
	if response.StatusCode != http.StatusNotFound {
		defer response.Body.Close()
		var answer struct {
			Held bool `json:"held"`
		}
		if response.StatusCode != http.StatusOK || json.NewDecoder(io.LimitReader(response.Body, 1<<10)).Decode(&answer) != nil || !answer.Held {
			return unverified
		}
		return nil
	}
	response.Body.Close()
	response, err = get(path)
	if err != nil {
		return err
	}
	defer response.Body.Close()
	data, err := io.ReadAll(io.LimitReader(response.Body, network.MaxBlobBytes+1))
	if err != nil {
		return err
	}
	sum := sha256.Sum256(data)
	if response.StatusCode != http.StatusOK || len(data) > network.MaxBlobBytes || hex.EncodeToString(sum[:]) != sha {
		return unverified
	}
	return nil
}

func archiveSessionRefs(ctx context.Context, db interface {
	QueryContext(context.Context, string, ...any) (*sql.Rows, error)
}, id string) ([]string, error) {
	rows, err := db.QueryContext(ctx, "SELECT sha FROM archive_blobs WHERE session_id=? ORDER BY sha", id)
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	refs := []string{}
	for rows.Next() {
		var sha string
		if err := rows.Scan(&sha); err != nil {
			return nil, err
		}
		if valid, err := network.ValidateBlobSHA(sha); err != nil || valid != sha {
			return nil, errors.New("invalid archived blob hash")
		}
		refs = append(refs, sha)
	}
	return refs, rows.Err()
}

func removeArchivedBlobFiles(dir string) error {
	if _, err := os.Lstat(dir); errors.Is(err, os.ErrNotExist) {
		return nil
	} else if err != nil {
		return err
	}
	lock := flock.New(dir + "/blobs.lock")
	if err := lock.Lock(); err != nil {
		return err
	}
	defer lock.Unlock()
	root, err := os.OpenRoot(dir)
	if err != nil {
		return err
	}
	defer root.Close()
	files, err := fs.ReadDir(root.FS(), "blobs")
	if errors.Is(err, os.ErrNotExist) {
		return nil
	}
	if err != nil {
		return err
	}
	for _, file := range files {
		if _, err := network.ValidateBlobSHA(file.Name()); err != nil || !file.Type().IsRegular() {
			return errors.New("unexpected file in archived blob directory")
		}
		if err := root.Remove("blobs/" + file.Name()); err != nil {
			return err
		}
	}
	return root.Remove("blobs")
}
