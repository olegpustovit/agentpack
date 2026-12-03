package gateway

import (
	"errors"
	"io"
	"net/http"
	"os"
	"path/filepath"
	"strings"

	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/session"
)

const conversationFileLimit = 2 << 20

func (g *Gateway) serveConversationFile(w http.ResponseWriter, r *http.Request) {
	w.Header().Set("Cache-Control", "no-store")
	ctx := r.Context()
	actor, _ := session.ActorFrom(ctx)
	owner, err := g.isOwner(ctx)
	if err != nil {
		fail(w, r, err)
		return
	}
	if !owner || !actor.CanStartNewFolder() || actor.Chat != "" {
		http.Error(w, "Only the gateway owner can open files from a chat.", http.StatusForbidden)
		return
	}
	info, ok := sessionRow(ctx, r.PathValue("id"))
	if !ok || info.Transport != "acp" {
		http.Error(w, "Chat unavailable on this machine.", http.StatusNotFound)
		return
	}
	path := filepath.FromSlash(r.URL.Query().Get("path"))
	ext := strings.ToLower(filepath.Ext(path))
	if !filepath.IsAbs(path) || strings.ContainsRune(path, 0) || path != filepath.Clean(path) ||
		(ext != ".md" && ext != ".txt") {
		badRequest(w, "Choose an absolute Markdown or text file path.")
		return
	}
	// The agent can write reports in its workspace or in the machine's temporary directory.
	// Unix agents also use /tmp directly, including on macOS where TMPDIR points elsewhere.
	for _, directory := range []string{info.Directory, os.TempDir(), "/tmp"} {
		if !filepath.IsAbs(directory) {
			continue
		}
		name, err := filepath.Rel(directory, path)
		if err != nil || name == "." || !filepath.IsLocal(name) {
			continue
		}
		hidden := false
		for part := range strings.SplitSeq(filepath.ToSlash(name), "/") {
			hidden = hidden || strings.HasPrefix(part, ".")
		}
		if hidden {
			break
		}
		body, err := readConversationFile(directory, name)
		if err != nil {
			if event := obs.From(ctx); event != nil {
				event.Fail(errors.New("could not open a linked chat file"))
			}
			break
		}
		w.Header().Set("Content-Type", "text/plain; charset=utf-8")
		_, _ = w.Write(body)
		return
	}
	http.Error(w, "The file is unavailable on the chat’s machine. It may have moved or been removed.", http.StatusNotFound)
}

func readConversationFile(directory, name string) ([]byte, error) {
	root, err := os.OpenRoot(directory)
	if err != nil {
		return nil, err
	}
	defer root.Close()
	before, err := root.Lstat(name)
	if err != nil || !before.Mode().IsRegular() || before.Size() > conversationFileLimit {
		return nil, errors.New("unavailable text file")
	}
	file, err := root.Open(name)
	if err != nil {
		return nil, err
	}
	defer file.Close()
	info, err := file.Stat()
	if err != nil || !os.SameFile(before, info) || !info.Mode().IsRegular() {
		return nil, errors.New("text file changed while opening")
	}
	body, err := io.ReadAll(io.LimitReader(file, conversationFileLimit+1))
	if err != nil || len(body) > conversationFileLimit {
		return nil, errors.New("could not read text file")
	}
	return body, nil
}
