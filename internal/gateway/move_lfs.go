package gateway

import (
	"archive/tar"
	"context"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"io"
	"net/http"
	"os"
	"path/filepath"
	"strings"

	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/paths"
)

const moveLFSContentType = "application/x-agentpack-lfs-tar"

type moveLFSObject struct {
	OID        string
	Size       int64
	Downloaded bool
}

// A Git bundle carries the pointers. Enumerate only objects at the commits the move checks out.
func moveLFSObjects(ctx context.Context, top, head, snap string) (map[string]moveLFSObject, error) {
	if _, err := paths.LookPathForBackground("git-lfs"); err != nil {
		return nil, nil
	}
	refs := []string{head}
	if snap != head {
		refs = append(refs, snap)
	}
	objects := make(map[string]moveLFSObject)
	for _, ref := range refs {
		out, err := network.RunGit(ctx, gitSlowTimeout, top, "-c", "lfs.fetchinclude=", "-c", "lfs.fetchexclude=", "lfs", "ls-files", "--json", ref)
		if err != nil {
			return nil, err
		}
		var list struct{ Files []moveLFSObject }
		if err := json.Unmarshal([]byte(out), &list); err != nil {
			return nil, err
		}
		for _, object := range list.Files {
			if len(object.OID) != 64 || !gitObject.MatchString(object.OID) || object.Size < 0 {
				return nil, errors.New("invalid Git LFS pointer")
			}
			if old, ok := objects[object.OID]; ok && old.Size != object.Size {
				return nil, errors.New("conflicting sizes for a Git LFS object")
			}
			objects[object.OID] = object
		}
	}
	return objects, nil
}

func moveLFSStorage(ctx context.Context, top string) (string, error) {
	out, err := network.RunGit(ctx, network.GitTimeout, top, "lfs", "env")
	if err != nil {
		return "", errors.New("could not read Git LFS storage location")
	}
	for line := range strings.SplitSeq(out, "\n") {
		if dir, ok := strings.CutPrefix(strings.TrimSuffix(line, "\r"), "LocalMediaDir="); ok && filepath.IsAbs(dir) {
			return dir, nil
		}
	}
	return "", errors.New("Git LFS did not report an absolute storage location")
}

func moveLFSPath(oid string) string { return filepath.Join(oid[:2], oid[2:4], oid) }

func writeMoveLFS(ctx context.Context, top, head, snap string, w io.Writer) error {
	objects, err := moveLFSObjects(ctx, top, head, snap)
	if err != nil {
		return err
	}
	archive := tar.NewWriter(w)
	if len(objects) == 0 {
		return archive.Close()
	}
	storage, err := moveLFSStorage(ctx, top)
	if err != nil {
		return err
	}
	root, err := os.OpenRoot(storage)
	if errors.Is(err, os.ErrNotExist) {
		return archive.Close()
	}
	if err != nil {
		return err
	}
	defer root.Close()
	for oid, object := range objects {
		if !object.Downloaded {
			continue
		}
		path := moveLFSPath(oid)
		info, err := root.Lstat(path)
		if errors.Is(err, os.ErrNotExist) {
			continue // Checkout can still fetch an uncached object from its remote.
		}
		if err != nil {
			return err
		}
		if !info.Mode().IsRegular() || info.Size() != object.Size {
			continue
		}
		if err := archive.WriteHeader(&tar.Header{Name: oid, Typeflag: tar.TypeReg, Mode: 0o600, Size: object.Size}); err != nil {
			return err
		}
		file, err := root.Open(path)
		if err != nil {
			return err
		}
		_, err = io.Copy(archive, file)
		if err := errors.Join(err, file.Close()); err != nil {
			return err
		}
	}
	return archive.Close()
}

func (g *Gateway) fetchMoveLFS(ctx context.Context, from, account, id, top, head, snap string) error {
	objects, err := moveLFSObjects(ctx, top, head, snap)
	if err != nil {
		return err
	}
	missing := false
	for _, object := range objects {
		if !object.Downloaded {
			missing = true
			break
		}
	}
	if !missing {
		return nil
	}
	storage, err := moveLFSStorage(ctx, top)
	if err != nil {
		return err
	}
	response, err := g.moveCall(ctx, from, account, http.MethodGet, "/api/mesh/moves/"+id+"/bundle?lfs=1", nil)
	if err != nil {
		return err
	}
	defer response.Body.Close()
	if response.Header.Get("Content-Type") == "application/octet-stream" {
		// Older sources ignore the query; checkout can still download from a configured remote.
		return nil
	}
	if response.Header.Get("Content-Type") != moveLFSContentType {
		return errors.New("unexpected Git LFS response from the source")
	}
	archive := tar.NewReader(response.Body)
	for {
		header, err := archive.Next()
		if errors.Is(err, io.EOF) {
			_, err = io.Copy(io.Discard, response.Body)
			return err
		}
		if err != nil {
			return err
		}
		object, known := objects[header.Name]
		if !known || header.Typeflag != tar.TypeReg || header.Size != object.Size {
			return errors.New("unexpected Git LFS object from the source")
		}
		delete(objects, header.Name)
		if !object.Downloaded {
			if err := storeMoveLFSObject(storage, object.OID, archive); err != nil {
				return err
			}
		}
	}
}

func storeMoveLFSObject(storage, oid string, data io.Reader) error {
	target := filepath.Join(storage, moveLFSPath(oid))
	if err := os.MkdirAll(filepath.Dir(target), 0o755); err != nil {
		return err
	}
	file, err := os.CreateTemp(filepath.Dir(target), ".move-*")
	if err != nil {
		return err
	}
	defer os.Remove(file.Name())
	digest := sha256.New()
	_, err = io.Copy(io.MultiWriter(file, digest), data)
	if err := errors.Join(err, file.Close()); err != nil {
		return err
	}
	if hex.EncodeToString(digest.Sum(nil)) != oid {
		return errors.New("Git LFS object failed its SHA-256 check")
	}
	return os.Rename(file.Name(), target)
}
