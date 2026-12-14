package gateway

import (
	"bytes"
	"errors"
	"io/fs"
	"mime"
	"net/http"
	"os"
	"path"
	"path/filepath"
	"runtime"
	"strings"
	"time"
)

var embeddedUI fs.FS

// uiBuildID reads Vite's generated entry name, without hashing or scanning assets.
func uiBuildID(files fs.FS) string {
	if files == nil {
		return ""
	}
	index, err := fs.ReadFile(files, "index.html")
	if err != nil {
		return ""
	}
	_, suffix, found := strings.Cut(string(index), `src="/assets/index-`)
	if !found {
		return ""
	}
	id, _, found := strings.Cut(suffix, `.js"`)
	if !found {
		return ""
	}
	return id
}

// WebAssets selects the UI build for this gateway process.
func WebAssets() http.Handler {
	exe, _ := os.Executable()
	files := uiFiles(exe)
	return webAssetHandler{Handler: webAssets(files), files: files}
}

type webAssetHandler struct {
	http.Handler
	files fs.FS
}

func uiFiles(exe string) fs.FS {
	if build := selectUIBuild(exe); build != nil {
		return build.FS()
	}
	return embeddedUI
}

func selectUIBuild(exe string) *os.Root {
	if dir := os.Getenv("AGENTPACK_UI"); dir != "" {
		return openUIBuild(dir)
	}
	if exe == "" {
		return nil
	}
	if resolved, err := filepath.EvalSymlinks(exe); err == nil {
		exe = resolved
	}
	bin := filepath.Dir(exe)
	if runtime.GOOS == "darwin" && filepath.Base(bin) == "MacOS" {
		contents := filepath.Dir(bin)
		if filepath.Base(contents) == "Contents" && filepath.Ext(filepath.Dir(contents)) == ".app" {
			if build := findUIBuild(filepath.Join(contents, "Resources")); build != nil {
				return build
			}
		}
	}

	for _, dir := range []string{bin, filepath.Dir(bin)} {
		if build := findUIBuild(dir); build != nil {
			return build
		}
	}
	return nil
}

func findUIBuild(root string) *os.Root {
	dir := filepath.Join(root, "ui")
	pointer, err := os.ReadFile(filepath.Join(root, "ui.current"))
	if err == nil {
		digest := strings.TrimSuffix(string(pointer), "\n")
		if len(digest) != 64 || strings.IndexFunc(digest, func(c rune) bool {
			return !strings.ContainsRune("0123456789abcdef", c)
		}) >= 0 {
			return nil
		}
		return openUIBuild(filepath.Join(dir, digest))
	}
	if !errors.Is(err, os.ErrNotExist) {
		return nil
	}
	entries, err := os.ReadDir(dir)
	if err != nil {
		return nil
	}
	var build *os.Root
	for _, entry := range entries {
		if !entry.IsDir() {
			continue
		}
		candidate := openUIBuild(filepath.Join(dir, entry.Name()))
		if candidate == nil {
			continue
		}
		if build != nil {
			_ = build.Close()
			_ = candidate.Close()
			return nil
		}
		build = candidate
	}
	return build
}

func openUIBuild(dir string) *os.Root {
	root, err := os.OpenRoot(dir)
	if err != nil {
		return nil
	}
	if info, err := root.Stat("index.html"); err == nil && info.Mode().IsRegular() {
		return root
	}
	_ = root.Close()
	return nil
}

// spaRoutes are first path segments the client router owns; a missing file under them gets index.html.
var spaRoutes = []string{"/sessions", "/library", "/machines", "/limits", "/settings", "/login"}

func webAssets(files fs.FS) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Method != http.MethodGet && r.Method != http.MethodHead {
			w.Header().Set("Allow", "GET, HEAD")
			http.Error(w, "method not allowed", http.StatusMethodNotAllowed)
			return
		}
		if files == nil {
			http.Error(w, "Agentpack UI bundle is unavailable", http.StatusServiceUnavailable)
			return
		}
		index := "index.html"
		if _, err := fs.Stat(files, index); err != nil {
			index = "placeholder.html"
		}
		name := strings.TrimPrefix(path.Clean("/"+r.URL.Path), "/")
		if strings.HasSuffix(name, ".map") || strings.HasSuffix(name, ".map.gz") {
			http.NotFound(w, r)
			return
		}
		if name == "" {
			name = index
		}
		if info, err := fs.Stat(files, name); err == nil && !info.IsDir() {
			serveAsset(w, r, files, name)
			return
		}
		switch {
		case strings.HasPrefix("/"+name, "/assets/"):
			http.NotFound(w, r)
		case isSPARoute("/" + name):
			serveAsset(w, r, files, index)
		case path.Ext(name) != "":
			http.NotFound(w, r)
		default:
			serveAsset(w, r, files, index)
		}
	})
}

func isSPARoute(urlPath string) bool {
	for _, route := range spaRoutes {
		if urlPath == route || strings.HasPrefix(urlPath, route+"/") {
			return true
		}
	}
	return false
}

func serveAsset(w http.ResponseWriter, r *http.Request, files fs.FS, name string) {
	data, err := fs.ReadFile(files, name)
	if err != nil {
		http.NotFound(w, r)
		return
	}
	w.Header().Set("Content-Type", contentType(name))
	w.Header().Set("Vary", "Accept-Encoding")
	if strings.HasPrefix(name, "assets/") {
		w.Header().Set("Cache-Control", "public, max-age=31536000, immutable")
	} else {
		w.Header().Set("Cache-Control", "no-cache")
	}
	if strings.Contains(r.Header.Get("Accept-Encoding"), "gzip") {
		if zipped, err := fs.ReadFile(files, name+".gz"); err == nil {
			data = zipped
			w.Header().Set("Content-Encoding", "gzip")
		}
	}
	http.ServeContent(w, r, name, time.Time{}, bytes.NewReader(data))
}

// contentType pins the types the browser depends on, so host mime databases cannot change them.
func contentType(name string) string {
	switch ext := path.Ext(name); ext {
	case ".js":
		return "text/javascript; charset=utf-8"
	case ".css":
		return "text/css; charset=utf-8"
	case ".html":
		return "text/html; charset=utf-8"
	case ".webmanifest":
		return "application/manifest+json"
	default:
		if t := mime.TypeByExtension(ext); t != "" {
			return t
		}
		return "application/octet-stream"
	}
}
