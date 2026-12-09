package gateway

import (
	"bytes"
	"context"
	"crypto/sha1"
	"crypto/sha256"
	"encoding/json"
	"errors"
	"fmt"
	"io/fs"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"time"

	"github.com/olegpustovit/agentpack/internal/cache"
	"github.com/olegpustovit/agentpack/internal/lockfile"
	"github.com/olegpustovit/agentpack/internal/manifest"
	"github.com/olegpustovit/agentpack/internal/mode"
	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/paths"
	"github.com/olegpustovit/agentpack/internal/registry"
	"github.com/olegpustovit/agentpack/internal/staging"
	packSync "github.com/olegpustovit/agentpack/internal/sync"
)

type artifactDefinitionFile struct {
	Bytes []byte      `json:"bytes"`
	Mode  fs.FileMode `json:"mode"`
}

type artifactMoveJournal struct {
	Version                                 int
	Directory                               artifactDestination
	Operation, Request, Review, Head, Phase string
	Returning                               bool
	Receipt                                 string
	SkillAlias                              bool
	Package                                 registry.SavedPackage
	Items                                   []registry.SavedPackageItem
	Files                                   []artifactMoveFile
	Modes                                   []string
	IndexBefore, IndexAfter                 string
	Before, After                           [2]artifactDefinitionFile
	ClosingReceipt                          string
}

func newArtifactMove(dir artifactDestination, operation, request string, items []staging.ProjectArtifact) (artifactMoveJournal, error) {
	journal := artifactMoveJournal{Version: 1, Directory: dir, Operation: operation, Request: request, Receipt: operation}
	before, err := readArtifactDefinition(dir.Root)
	if err != nil {
		return journal, err
	}
	journal.Before = before
	tree, err := os.OpenRoot(dir.Checkout)
	if err != nil {
		return journal, err
	}
	defer tree.Close()
	alias, aliasErr := tree.Readlink(".agents/skills")
	if aliasErr == nil {
		if !filepath.IsAbs(alias) {
			alias = filepath.Join(dir.Checkout, ".agents", alias)
		}
		journal.SkillAlias = filepath.Clean(alias) == filepath.Join(dir.Checkout, ".claude", "skills")
	}
	for _, item := range items {
		journal.Items = append(journal.Items, registry.SavedPackageItem{ID: item.ID, Paths: item.Paths, ContentHash: item.ContentHash})
		for _, source := range item.Paths {
			for _, file := range item.Files {
				name := source
				if item.Kind == "skill" {
					name += strings.TrimPrefix(file.Path, "skills/"+item.Name)
				}
				if err := openArtifactParents(tree, name, false); err != nil {
					return journal, err
				}
				info, err := tree.Lstat(filepath.FromSlash(name))
				if err != nil || !info.Mode().IsRegular() || (info.Mode()&0o111 != 0) != file.Executable {
					return journal, registry.ErrPreviewChanged
				}
				entry := artifactMoveFile{Path: name, Source: file.Path, Mode: info.Mode().Perm()}
				if present, err := artifactWorktreeFile(tree, entry, file.Data); err != nil || !present {
					return journal, registry.ErrPreviewChanged
				}
				journal.Files = append(journal.Files, entry)
			}
		}
	}
	slices.SortFunc(journal.Files, func(a, b artifactMoveFile) int { return strings.Compare(a.Path, b.Path) })
	return journal, nil
}

func (journal artifactMoveJournal) filePaths() []string {
	result := make([]string, 0, len(journal.Files))
	for _, file := range journal.Files {
		result = append(result, file.Path)
	}
	return result
}

func (journal artifactMoveJournal) preview(name string) artifactMovePreview {
	definition := "repo"
	if journal.Directory.Folded {
		definition = "folded"
	}
	return artifactMovePreview{PreviewDigest: journal.Review, Paths: journal.filePaths(), PackageName: name, Definition: definition, Modes: journal.Modes}
}

func (journal artifactMoveJournal) result() any {
	if journal.Returning {
		return artifactPutBackResult{Restored: true, Paths: journal.filePaths()}
	}
	return artifactMoveResult{SavedPackage: journal.Package, Extracted: true, Receipt: journal.Receipt}
}

func readArtifactDefinition(root string) (result [2]artifactDefinitionFile, err error) {
	for i, name := range []string{paths.ManifestName, paths.LockfileName} {
		filename := filepath.Join(root, name)
		info, e := os.Lstat(filename)
		if errors.Is(e, os.ErrNotExist) {
			continue
		}
		if e != nil {
			return result, e
		}
		if !info.Mode().IsRegular() || info.Size() > 2<<20 {
			return result, errArtifactMoveUnavailable
		}
		data, e := paths.ReadRegularMetadata(filename)
		if e != nil {
			return result, e
		}
		result[i] = artifactDefinitionFile{Bytes: data, Mode: info.Mode().Perm()}
	}
	return result, nil
}

func sameArtifactDefinition(a, b artifactDefinitionFile) bool {
	return a.Mode == b.Mode && (a.Bytes == nil) == (b.Bytes == nil) && bytes.Equal(a.Bytes, b.Bytes)
}

func replaceArtifactDefinition(root string, before, after [2]artifactDefinitionFile) error {
	current, err := readArtifactDefinition(root)
	if err != nil {
		return err
	}
	for i := range current {
		if !sameArtifactDefinition(current[i], before[i]) && !sameArtifactDefinition(current[i], after[i]) {
			return registry.ErrPreviewChanged
		}
	}
	for i, name := range []string{paths.ManifestName, paths.LockfileName} {
		if sameArtifactDefinition(current[i], after[i]) {
			continue
		}
		filename := filepath.Join(root, name)
		if after[i].Bytes == nil {
			if err := os.Remove(filename); err != nil {
				return err
			}
			continue
		}
		if err := paths.WriteAtomic(filename, after[i].Bytes, after[i].Mode, paths.SyncFileAndParent); err != nil {
			return err
		}
	}
	return nil
}

func artifactDefinition(files [2]artifactDefinitionFile) (*manifest.Manifest, lockfile.PackLock, error) {
	var project *manifest.Manifest
	var locked lockfile.PackLock
	var err error
	if files[0].Bytes != nil {
		project, err = manifest.Parse(files[0].Bytes)
		if err != nil {
			return nil, locked, err
		}
	}
	if files[1].Bytes != nil {
		locked, err = lockfile.Parse(files[1].Bytes)
		if err != nil {
			return nil, locked, err
		}
		err = cache.CheckLockEntries(locked)
	}
	return project, locked, err
}

func (journal *artifactMoveJournal) candidateDefinition(pin lockfile.Package, returning bool) error {
	project, locked, err := artifactDefinition(journal.Before)
	if err != nil {
		return err
	}
	candidate, err := os.MkdirTemp("", "ap-artifact-definition-")
	if err != nil {
		return err
	}
	defer os.RemoveAll(candidate)
	if journal.Before[0].Bytes == nil {
		if returning {
			return registry.ErrPreviewChanged
		}
		if err := manifest.WriteStub(candidate, filepath.Base(journal.Directory.Checkout), "0.0.1"); err != nil {
			return err
		}
	} else if err := os.WriteFile(paths.ManifestPath(candidate), journal.Before[0].Bytes, 0o600); err != nil {
		return err
	}
	if returning {
		dependency, ok := project.Dependencies[pin.Module]
		if !ok || dependency.Table == nil || dependency.Table.Commit == nil || *dependency.Table.Commit != pin.Commit {
			return registry.ErrPreviewChanged
		}
		if !slices.Contains(locked.Packages, pin) {
			return registry.ErrPreviewChanged
		}
		if err := manifest.RemoveDependencyEntry(candidate, pin.Module); err != nil {
			return err
		}
		locked.Packages = slices.DeleteFunc(locked.Packages, func(pkg lockfile.Package) bool { return pkg.Module == pin.Module })
	} else {
		if project != nil {
			if _, exists := project.Dependencies[pin.Module]; exists {
				return packSync.ErrLibraryConflict
			}
		}
		if slices.ContainsFunc(locked.Packages, func(pkg lockfile.Package) bool { return pkg.Module == pin.Module }) {
			return packSync.ErrLibraryConflict
		}
		if err := manifest.AppendDependencyPin(candidate, pin.Module, pin.Commit); err != nil {
			return err
		}
		locked.Packages = append(locked.Packages, pin)
	}
	manifestBytes, err := os.ReadFile(paths.ManifestPath(candidate))
	if err != nil {
		return err
	}
	lockBytes, err := locked.Encode()
	if err != nil {
		return err
	}
	journal.After = [2]artifactDefinitionFile{{Bytes: manifestBytes, Mode: journal.Before[0].Mode}, {Bytes: lockBytes, Mode: journal.Before[1].Mode}}
	for i := range journal.After {
		if journal.Before[i].Bytes == nil {
			journal.After[i].Mode = 0o644
		}
	}
	return nil
}

func (journal artifactMoveJournal) pin() lockfile.Package {
	pkg := journal.Package
	pin := cache.LibraryPackage(pkg.ID, pkg.Commit, pkg.Name, pkg.ContentHash)
	pin.Direct = true
	return pin
}

func (journal artifactMoveJournal) fileBytes() (map[string][]byte, error) {
	pin := journal.pin()
	if err := cache.VerifyPackage(pin); err != nil {
		return nil, err
	}
	entry, err := cache.EntryDir(pin.CacheKey)
	if err != nil {
		return nil, err
	}
	root, err := os.OpenRoot(entry)
	if err != nil {
		return nil, err
	}
	defer root.Close()
	result := make(map[string][]byte, len(journal.Files))
	for _, file := range journal.Files {
		if !cache.PortableTreePath(file.Source) {
			return nil, registry.ErrSavedInput
		}
		if _, ok := result[file.Source]; ok {
			continue
		}
		data, err := root.ReadFile(filepath.FromSlash(file.Source))
		if err != nil {
			return nil, err
		}
		result[file.Source] = data
	}
	return result, nil
}

func (journal artifactMoveJournal) validateFiles(removed bool) error {
	items, err := staging.DiscoverProjectArtifacts(journal.Directory.Checkout)
	if err != nil {
		return err
	}
	for _, expected := range journal.Items {
		var discovered *staging.ProjectArtifact
		for i := range items {
			if items[i].ID == expected.ID {
				discovered = &items[i]
				break
			}
		}
		if removed {
			if discovered != nil {
				return registry.ErrPreviewChanged
			}
		} else if discovered == nil || discovered.ContentHash != expected.ContentHash || !slices.Equal(discovered.Paths, expected.Paths) {
			return registry.ErrPreviewChanged
		}
	}
	return nil
}

func artifactModes(workspace string, project *manifest.Manifest, locked lockfile.PackLock, items []staging.ProjectArtifact) (map[string]map[string]bool, error) {
	catalog, err := packSync.BuildCapabilityCatalog(workspace, &locked, project)
	if err != nil {
		return nil, err
	}
	result := make(map[string]map[string]bool)
	for _, name := range projectModeNames(project) {
		definition := mode.ImplicitDefault()
		if project != nil {
			definition, _ = project.ModeDefinition(name)
		}
		mode, err := mode.NewEffective(name, definition, catalog)
		if err != nil {
			return nil, err
		}
		visible := make(map[string]bool)
		for _, item := range items {
			for _, file := range item.Files {
				for _, source := range item.Paths {
					if strings.HasPrefix(source, ".claude/") {
						visible[file.Path] = true
						break
					}
					name := strings.TrimPrefix(source, ".agents/")
					if item.Kind == "skill" {
						name = file.Path
					}
					allowed, err := mode.AllowsDotAgentsPath(name)
					if err != nil {
						return nil, err
					}
					visible[file.Path] = visible[file.Path] || allowed
				}
			}
		}
		result[name] = visible
	}
	return result, nil
}

func (journal artifactMoveJournal) verifyBeforeMove(pin lockfile.Package, visible map[string]map[string]bool) error {
	project, locked, err := artifactDefinition(journal.After)
	if err != nil {
		return err
	}
	catalog, err := packSync.BuildCapabilityCatalog(journal.Directory.Checkout, &locked, project)
	if err != nil {
		return err
	}
	for _, name := range journal.Modes {
		definition, _ := project.ModeDefinition(name)
		mode, err := mode.NewEffective(name, definition, catalog)
		if err != nil {
			return err
		}
		pipeline := staging.Pipeline{ProjectRoot: journal.Directory.Root, WorkspaceRoot: journal.Directory.Checkout, Mode: mode, Lock: locked, Manifest: project}
		if err := pipeline.VerifyLibraryProjection(pin, visible[name], false); err != nil {
			return errors.Join(errArtifactBlocked, err)
		}
	}
	return nil
}

func (g *Gateway) applyArtifactMove(ctx context.Context, journal *artifactMoveJournal, visible map[string]map[string]bool) error {
	if journal.Directory.Folded {
		if err := paths.EnsurePrivateDirectory(journal.Directory.Root); err != nil {
			return err
		}
	}
	journal.Phase = "prepared"
	if err := g.writeArtifactJournal(*journal); err != nil {
		return err
	}
	if err := g.guardArtifactMove(*journal, true); err != nil {
		journal.Phase = "rolled_back"
		return errors.Join(err, g.writeArtifactJournal(*journal), g.guardArtifactMove(*journal, false))
	}
	// An interrupted or timed-out request still completes the local transaction.
	apply, cancel := context.WithTimeout(context.WithoutCancel(ctx), 2*time.Minute)
	defer cancel()
	err := g.changeArtifactFiles(apply, *journal)
	if err == nil {
		err = journal.syncArtifacts(apply, visible)
	}
	if err != nil {
		recovery, recoverCancel := context.WithTimeout(context.WithoutCancel(ctx), 2*time.Minute)
		defer recoverCancel()
		return errors.Join(err, g.rollbackArtifactMove(recovery, *journal))
	}
	journal.Phase = "publish"
	if err := g.writeArtifactJournal(*journal); err != nil {
		return err
	}
	return g.publishArtifactMove(apply, journal)
}

func (g *Gateway) changeArtifactFiles(ctx context.Context, journal artifactMoveJournal) error {
	if !journal.Returning {
		head, err := gitLine(ctx, journal.Directory.Checkout, "rev-parse", "HEAD")
		if err != nil || head != journal.Head {
			return registry.ErrPreviewChanged
		}
		if err := journal.checkIndexBytes(); err != nil {
			return err
		}
		files := strings.Join(journal.filePaths(), "\x00") + "\x00"
		if _, err := runGitInput(ctx, gitTimeout, journal.Directory.Checkout, artifactGitEnv, strings.NewReader(files), "rm", "--pathspec-from-file=-", "--pathspec-file-nul"); err != nil {
			return errArtifactGit
		}
		if journal.SkillAlias {
			if err := preserveArtifactAliasRoot(journal.Directory.Checkout); err != nil {
				return err
			}
		}
		index, err := artifactGitIndex(ctx, journal.Directory.Checkout, journal.filePaths())
		if err != nil || index != "" {
			return registry.ErrPreviewChanged
		}
		return journal.validateFiles(true)
	}
	files, err := journal.fileBytes()
	if err != nil {
		return err
	}
	root, err := os.OpenRoot(journal.Directory.Checkout)
	if err != nil {
		return err
	}
	defer root.Close()
	for _, file := range journal.Files {
		if err := writeArtifactWorktreeFile(root, file, files[file.Source]); err != nil {
			return err
		}
	}
	if err := updateArtifactIndex(ctx, journal.Directory.Checkout, journal.IndexBefore, journal.IndexAfter, journal.filePaths()); err != nil {
		return err
	}
	return journal.validateFiles(false)
}

func preserveArtifactAliasRoot(checkout string) error {
	root, err := os.OpenRoot(checkout)
	if err != nil {
		return err
	}
	defer root.Close()
	return openArtifactParents(root, ".claude/skills/SKILL.md", true)
}

func (journal artifactMoveJournal) syncArtifacts(ctx context.Context, visible map[string]map[string]bool) error {
	service := packSync.Service{WorkspaceRoot: journal.Directory.Checkout}
	verify := func(pipeline staging.Pipeline) error {
		if !journal.Returning {
			if err := pipeline.VerifyLibraryProjection(journal.pin(), visible[pipeline.Mode.Name()], true); err != nil {
				return err
			}
		} else if err := journal.validateFiles(false); err != nil {
			return err
		}
		changes, recorded, err := pipeline.StagedDrift(true)
		if err != nil {
			return err
		}
		if !recorded || len(changes) != 0 {
			return errors.New("artifact staging manifest verification failed")
		}
		return nil
	}
	return service.SyncReviewed(ctx, journal.Directory.Root, journal.Modes, journal.After[0].Bytes, journal.After[1].Bytes, verify, func() error {
		return replaceArtifactDefinition(journal.Directory.Root, journal.Before, journal.After)
	})
}

func (g *Gateway) publishArtifactMove(ctx context.Context, journal *artifactMoveJournal) error {
	directory := journal.Directory
	actual, err := readArtifactDefinition(directory.Root)
	if err != nil {
		return err
	}
	for i := range actual {
		if !sameArtifactDefinition(actual[i], journal.After[i]) {
			return registry.ErrPreviewChanged
		}
	}
	if err := journal.validateFiles(!journal.Returning); err != nil {
		return err
	}
	index, err := artifactGitIndex(ctx, directory.Checkout, journal.filePaths())
	if err != nil || index != journal.IndexAfter {
		return registry.ErrPreviewChanged
	}
	if directory.Folded {
		library := g.options.Library.Store
		row := directory.Row
		pack, head, err := packHead(library, row.AgentpackID)
		if err != nil {
			return err
		}
		parent := directory.Parent
		if len(pack.Heads) > 1 {
			return registry.ErrPreviewChanged
		}
		if head.ID != parent {
			same, _, err := registry.ComparePack(directory.Root, head)
			if err != nil || !same {
				return registry.ErrPreviewChanged
			}
			parent = head.ID
		}
		revision, err := capturePack(ctx, library, row, directory.Root, directory.Checkout, parent)
		if err != nil {
			return err
		}
		if err := markPackMaterialized(library, directory.Root, revision); err != nil {
			return err
		}
		row.Location = "agentpack"
		if err := g.store.PutProjectPack(ctx, row); err != nil {
			return err
		}
		if err := bindPackCheckout(g.options.Home, row.Key, directory.Checkout); err != nil {
			return err
		}
	}
	journal.Phase = "reload"
	if err := g.writeArtifactJournal(*journal); err != nil {
		return err
	}
	g.emitEvent(eventMessage{Topic: "projects"})
	return g.reloadArtifactMove(ctx, journal)
}

func (g *Gateway) reloadArtifactMove(ctx context.Context, journal *artifactMoveJournal) error {
	if err := g.guardArtifactMove(*journal, false); err != nil {
		return err
	}
	if err := g.reloadPack(ctx, journal.Directory.Root); err != nil {
		return errors.Join(ErrProjectReload, err)
	}
	journal.Phase = "done"
	return g.writeArtifactJournal(*journal)
}

func (g *Gateway) rollbackArtifactMove(ctx context.Context, journal artifactMoveJournal) error {
	if err := g.cacheArtifactPin(journal.pin()); err != nil {
		return err
	}
	data, err := journal.fileBytes()
	if err != nil {
		return err
	}
	root, err := os.OpenRoot(journal.Directory.Checkout)
	if err != nil {
		return err
	}
	defer root.Close()
	current, err := artifactGitIndex(ctx, journal.Directory.Checkout, journal.filePaths())
	if err != nil || current != journal.IndexBefore && current != journal.IndexAfter {
		return registry.ErrPreviewChanged
	}
	head, err := gitLine(ctx, journal.Directory.Checkout, "rev-parse", "HEAD")
	if err != nil || head != journal.Head {
		return registry.ErrPreviewChanged
	}
	actual, err := readArtifactDefinition(journal.Directory.Root)
	if err != nil {
		return err
	}
	for i := range actual {
		if !sameArtifactDefinition(actual[i], journal.Before[i]) && !sameArtifactDefinition(actual[i], journal.After[i]) {
			return registry.ErrPreviewChanged
		}
	}
	present := make(map[string]bool, len(journal.Files))
	for _, file := range journal.Files {
		found, err := artifactWorktreeFile(root, file, data[file.Source])
		if err != nil {
			return err
		}
		present[file.Path] = found
	}
	for _, file := range journal.Files {
		if journal.Returning && present[file.Path] {
			if err := root.Remove(filepath.FromSlash(file.Path)); err != nil {
				return err
			}
		} else if !journal.Returning && !present[file.Path] {
			if err := writeArtifactWorktreeFile(root, file, data[file.Source]); err != nil {
				return err
			}
		}
	}
	if err := updateArtifactIndex(ctx, journal.Directory.Checkout, journal.IndexAfter, journal.IndexBefore, journal.filePaths()); err != nil {
		return err
	}
	if err := replaceArtifactDefinition(journal.Directory.Root, journal.After, journal.Before); err != nil {
		return err
	}
	service := packSync.Service{WorkspaceRoot: journal.Directory.Checkout}
	for _, name := range journal.Modes {
		if _, err := service.Sync(ctx, journal.Directory.Root, packSync.SyncOptions{WorkspaceRoot: journal.Directory.Checkout, Mode: name, Frozen: true, AllowMissingLock: journal.Before[1].Bytes == nil}); err != nil {
			return err
		}
	}
	journal.Phase = "rolled_back"
	if err := g.writeArtifactJournal(journal); err != nil {
		return err
	}
	return g.guardArtifactMove(journal, false)
}

func (g *Gateway) writeArtifactJournal(journal artifactMoveJournal) error {
	dir := g.options.Library.Store.ArtifactTransactions(journal.Directory.Checkout)
	if err := paths.EnsurePrivateDirectory(dir); err != nil {
		return err
	}
	data, err := json.Marshal(journal)
	if err != nil {
		return err
	}
	return paths.WriteAtomic(filepath.Join(dir, journal.Operation+".json"), data, 0o600, paths.SyncFileAndParent)
}

func (g *Gateway) readArtifactJournal(checkout, operation string) (artifactMoveJournal, error) {
	var journal artifactMoveJournal
	id, ok := artifactOperationID(operation)
	if !ok || id != operation {
		return journal, registry.ErrSavedInput
	}
	dir := g.options.Library.Store.ArtifactTransactions(checkout)
	filename := filepath.Join(dir, id+".json")
	info, err := os.Lstat(filename)
	if err != nil {
		return journal, err
	}
	if !info.Mode().IsRegular() || info.Size() > 16<<20 {
		return journal, registry.ErrSavedInput
	}
	data, err := paths.ReadRegularMetadata(filename)
	if err != nil {
		return journal, err
	}
	if len(data) > 16<<20 || json.Unmarshal(data, &journal) != nil || journal.Version != 1 || journal.Operation != operation || journal.Directory.Checkout != checkout || !validArtifactReceipt(journal) || len(journal.Files) == 0 || len(journal.Files) > 1024 {
		return journal, registry.ErrSavedInput
	}
	expected := checkout
	if journal.Directory.Folded {
		expected = paths.FoldedPackRoot(g.options.Home, journal.Directory.Row.Key)
	}
	if journal.Directory.Root != expected {
		return journal, registry.ErrSavedInput
	}
	for _, file := range journal.Files {
		if !cache.PortableTreePath(file.Path) || !cache.PortableTreePath(file.Source) || file.Mode != file.Mode.Perm() {
			return journal, registry.ErrSavedInput
		}
	}
	if identity, err := artifactCheckoutID(checkout); err != nil || identity != journal.Directory.Identity {
		return journal, registry.ErrPreviewChanged
	}
	return journal, nil
}

func (g *Gateway) replayArtifactMove(ctx context.Context, checkout, operation, digest, preview string) (any, bool, error) {
	journal, err := g.readArtifactJournal(checkout, operation)
	if errors.Is(err, os.ErrNotExist) {
		return nil, false, nil
	}
	if err != nil {
		return nil, true, err
	}
	if journal.Request != digest || preview != "" && journal.Review != preview {
		return nil, true, registry.ErrPreviewChanged
	}
	held, release, err := g.lockArtifactDestination(ctx, journal.Directory)
	if err != nil {
		return nil, true, err
	}
	defer release()
	journal, err = g.readArtifactJournal(checkout, operation)
	if err != nil {
		return nil, true, err
	}
	switch journal.Phase {
	case "publish":
		if err := g.publishArtifactMove(held, &journal); err != nil {
			return nil, true, err
		}
	case "reload":
		if err := g.reloadArtifactMove(held, &journal); err != nil {
			return nil, true, err
		}
	case "prepared":
		if err := g.rollbackArtifactMove(held, journal); err != nil {
			if event := obs.From(ctx); event != nil {
				event.Fail(errors.New("recover interrupted artifact transaction"))
			}
			return nil, true, err
		}
		return nil, false, nil
	case "rolled_back":
		return nil, false, g.guardArtifactMove(journal, false)
	case "done":
	default:
		return nil, true, registry.ErrSavedInput
	}
	if preview == "" {
		return journal.preview(journal.Package.Name), true, nil
	}
	return journal.result(), true, nil
}

func (journal artifactMoveJournal) checkIndexBytes() error {
	indexed, err := artifactIndexEntries(journal.IndexBefore)
	if err != nil {
		return err
	}
	files, err := journal.fileBytes()
	if err != nil {
		return err
	}
	checkout, err := os.OpenRoot(journal.Directory.Checkout)
	if err != nil {
		return err
	}
	defer checkout.Close()
	for _, file := range journal.Files {
		data := files[file.Source]
		metadata := indexed[file.Path]
		if metadata == "" || file.Mode&0o111 != artifactFileMode(metadata)&0o111 {
			return errArtifactGit
		}
		blob := append(fmt.Appendf(nil, "blob %d\x00", len(data)), data...)
		expected := artifactGitBlob(metadata)
		var actual string
		if len(expected) == 40 {
			actual = fmt.Sprintf("%x", sha1.Sum(blob))
		} else {
			actual = fmt.Sprintf("%x", sha256.Sum256(blob))
		}
		if actual != expected {
			return errArtifactGit
		}
		if present, err := artifactWorktreeFile(checkout, file, data); err != nil || !present {
			return registry.ErrPreviewChanged
		}
	}
	return nil
}

func (g *Gateway) guardArtifactMove(journal artifactMoveJournal, active bool) error {
	library := g.options.Library.Store
	directory := journal.Directory
	if err := library.GuardArtifactMove(directory.Root, journal.Operation, active); err != nil {
		return err
	}
	if directory.Checkout != directory.Root {
		return library.GuardArtifactMove(directory.Checkout, journal.Operation, active)
	}
	return nil
}
