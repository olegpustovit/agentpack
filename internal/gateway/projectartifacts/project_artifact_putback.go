package projectartifacts

import (
	"context"
	"errors"
	"os"
	"path/filepath"
	"strings"

	"github.com/olegpustovit/agentpack/internal/cache"
	"github.com/olegpustovit/agentpack/internal/lockfile"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/registry"
	"github.com/olegpustovit/agentpack/internal/staging"
)

type artifactExtraction struct {
	ID          string   `json:"id"`
	Module      string   `json:"module"`
	Name        string   `json:"name"`
	Revision    string   `json:"revision"`
	Paths       []string `json:"paths"`
	ContentHash string   `json:"content_hash"`
}

func (g *Service) putBackProjectArtifacts(ctx context.Context, in putBackPackageRequest) (any, error) {
	operation, valid := artifactOperationID(in.OperationID)
	if !valid {
		return nil, registry.ErrSavedInput
	}
	receipt, valid := artifactOperationID(in.Receipt)
	if !valid || receipt == operation {
		return nil, registry.ErrSavedInput
	}
	checkout, _, err := g.artifactCheckout(ctx, in.Directory)
	if err != nil {
		return nil, err
	}
	if g.library == nil {
		return nil, registry.ErrSavedUnavailable
	}
	digest := artifactJSONDigest([]string{"put-back", checkout, operation, receipt})
	if result, ok, err := g.replayArtifactMove(ctx, checkout, operation, digest, in.PreviewDigest); ok || err != nil {
		return result, err
	}
	dir, err := g.artifactMoveDestination(ctx, checkout)
	if err != nil {
		return nil, err
	}
	ctx, release, err := g.lockArtifactDestination(ctx, dir)
	if err != nil {
		return nil, err
	}
	defer release()
	if again, err := g.artifactMoveDestination(ctx, checkout); err != nil || again != dir {
		return nil, registry.ErrPreviewChanged
	}
	if result, ok, err := g.replayArtifactMove(ctx, checkout, operation, digest, in.PreviewDigest); ok || err != nil {
		return result, err
	}
	extract, err := g.readArtifactJournal(checkout, receipt)
	if errors.Is(err, os.ErrNotExist) {
		return nil, registry.ErrNotFound
	}
	if err != nil {
		return nil, err
	}
	if !extract.committed() || extract.Returning || extract.Directory.Root != dir.Root || extract.Directory.Identity != dir.Identity {
		return nil, registry.ErrPreviewChanged
	}
	if err := g.recoverOtherArtifactMoves(ctx, dir, operation); err != nil {
		return nil, err
	}
	extracted, err := g.artifactExtractions(dir.Checkout)
	if err != nil {
		return nil, err
	}
	active := false
	for _, entry := range extracted {
		if entry.ID == receipt {
			active = true
			break
		}
	}
	if !active {
		return nil, registry.ErrPreviewChanged
	}
	if err := artifactGitIdle(checkout); err != nil {
		return nil, err
	}
	plan := artifactMoveJournal{Version: 1, Directory: dir, Operation: operation, Request: digest, Receipt: receipt, Returning: true, ClosingReceipt: receipt, Package: extract.Package, Files: extract.Files, Items: extract.Items}
	plan.Before, err = readArtifactDefinition(dir.Root)
	if err != nil {
		return nil, err
	}
	if err := plan.candidateDefinition(plan.pin(), true); err != nil {
		return nil, err
	}
	project, locked, err := artifactDefinition(plan.After)
	if err != nil {
		return nil, err
	}
	selected := make([]staging.ProjectArtifact, 0, len(plan.Items))
	for _, item := range plan.Items {
		selected = append(selected, staging.ProjectArtifact{ID: item.ID})
	}
	if err := competingArtifactProviders(locked, selected); err != nil {
		return nil, err
	}
	plan.Modes = projectModeNames(project)
	plan.Head, err = network.GitLine(ctx, checkout, "rev-parse", "HEAD")
	if err != nil {
		return nil, errArtifactGit
	}
	paths := plan.filePaths()
	index, err := g.artifactGitIndex(ctx, checkout, paths)
	if err != nil || index != "" {
		return nil, registry.ErrPreviewChanged
	}
	head, err := g.artifactHeadIndex(ctx, checkout, paths)
	if err != nil {
		return nil, err
	}
	if len(head) != 0 {
		original, err := artifactIndexEntries(extract.IndexBefore)
		if err != nil || len(head) != len(original) {
			return nil, registry.ErrPreviewChanged
		}
		for name, metadata := range head {
			if original[name] != metadata {
				return nil, registry.ErrPreviewChanged
			}
		}
		plan.IndexAfter = extract.IndexBefore
	}
	if err := plan.validateEmptyPaths(); err != nil {
		return nil, err
	}
	plan.Review = artifactJSONDigest(plan)
	if in.PreviewDigest == "" {
		return plan.preview(plan.Package.Name), nil
	}
	if in.PreviewDigest != plan.Review {
		return nil, registry.ErrPreviewChanged
	}
	if err := g.cacheArtifactPin(plan.pin()); err != nil {
		return nil, err
	}
	if err := g.applyArtifactMove(ctx, &plan, nil); err != nil {
		return nil, err
	}
	return plan.result(), nil
}

func (journal artifactMoveJournal) validateEmptyPaths() error {
	root, err := os.OpenRoot(journal.Directory.Checkout)
	if err != nil {
		return err
	}
	defer root.Close()
	for _, file := range journal.Files {
		if err := openArtifactParents(root, file.Path, false); err != nil && !errors.Is(err, os.ErrNotExist) {
			return err
		}
		if _, err := root.Lstat(filepath.FromSlash(file.Path)); !errors.Is(err, os.ErrNotExist) {
			return registry.ErrPreviewChanged
		}
	}
	// An unoccupied entrypoint can still have newly authored support files.
	for _, item := range journal.Items {
		if !strings.HasPrefix(item.ID, "skill:") {
			continue
		}
		for _, dir := range item.Paths {
			if _, err := root.Lstat(filepath.FromSlash(dir)); !errors.Is(err, os.ErrNotExist) {
				return registry.ErrPreviewChanged
			}
		}
	}
	return journal.validateFiles(true)
}

func (g *Service) artifactExtractions(checkout string) ([]artifactExtraction, error) {
	var result []artifactExtraction
	journals, err := g.artifactJournals(checkout)
	if err != nil {
		return nil, err
	}
	closed := map[string]bool{}
	for _, journal := range journals {
		if journal.committed() && journal.Returning {
			closed[journal.ClosingReceipt] = true
		}
	}
	for _, journal := range journals {
		if !journal.committed() || journal.Returning || closed[journal.Receipt] {
			continue
		}
		pkg := journal.Package
		result = append(result, artifactExtraction{ID: journal.Receipt, Module: pkg.Module, Name: pkg.Name, Revision: pkg.Revision, Paths: journal.filePaths(), ContentHash: pkg.ContentHash})
	}
	return result, nil
}

func (g *Service) artifactJournals(checkout string) ([]artifactMoveJournal, error) {
	entries, err := os.ReadDir(g.library.ArtifactTransactions(checkout))
	if errors.Is(err, os.ErrNotExist) {
		return nil, nil
	}
	if err != nil {
		return nil, err
	}
	var result []artifactMoveJournal
	for _, entry := range entries {
		operation, found := strings.CutSuffix(entry.Name(), ".json")
		if !found {
			continue
		}
		journal, err := g.readArtifactJournal(checkout, operation)
		if errors.Is(err, registry.ErrPreviewChanged) {
			continue
		}
		if err != nil {
			return nil, err
		}
		result = append(result, journal)
	}
	return result, nil
}

func (g *Service) recoverOtherArtifactMoves(ctx context.Context, dir artifactDestination, operation string) error {
	journals, err := g.artifactJournals(dir.Checkout)
	if err != nil {
		return err
	}
	for _, journal := range journals {
		if journal.Operation == operation {
			continue
		}
		if journal.Phase != "prepared" && journal.Phase != "publish" {
			continue
		}
		if journal.Directory.Root != dir.Root || journal.Directory.Identity != dir.Identity {
			return registry.ErrPreviewChanged
		}
		if journal.Phase == "prepared" {
			err = g.rollbackArtifactMove(ctx, journal)
		} else {
			err = g.publishArtifactMove(ctx, &journal)
		}
		if err != nil {
			return err
		}
		// The caller must recalculate its reviewed definition after recovery.
		return registry.ErrPreviewChanged
	}
	return nil
}

func extractedWithActivePins(receipts []artifactExtraction, lock lockfile.PackLock) []artifactExtraction {
	visible := make([]artifactExtraction, 0, len(receipts))
	for _, receipt := range receipts {
		for _, pin := range lock.Packages {
			if pin.Module == receipt.Module {
				visible = append(visible, receipt)
				break
			}
		}
	}
	return visible
}

func validArtifactReceipt(journal artifactMoveJournal) bool {
	pin := journal.pin()
	if _, ok := cache.LibraryID(pin.Module); !ok {
		return false
	}
	return journal.Package.Module == pin.Module && journal.Package.CacheKey == pin.CacheKey && cache.CheckLockEntries(lockfile.PackLock{Packages: []lockfile.Package{pin}}) == nil
}

func (journal artifactMoveJournal) committed() bool {
	return journal.Phase == "done" || journal.Phase == "reload"
}
