package projectartifacts

import (
	"context"
	"errors"
	"os"
	"path/filepath"
	"slices"
	"strings"

	"github.com/olegpustovit/agentpack/internal/manifest"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/paths"
	"github.com/olegpustovit/agentpack/internal/registry"
	"github.com/olegpustovit/agentpack/internal/state"
)

func EjectIndexSnapshot(ctx context.Context, checkout string) (string, error) {
	entries, err := network.RunGit(ctx, network.GitTimeout, checkout, "ls-files", "--stage", "-z", "--", paths.ManifestName, paths.LockfileName)
	if err != nil {
		return "", err
	}
	staged, err := network.RunGit(ctx, network.GitTimeout, checkout, "diff", "--cached", "--name-only", "--no-renames", "--ita-visible-in-index", "-z", "--", paths.ManifestName, paths.LockfileName)
	if err != nil {
		return "", err
	}
	unstaged, err := network.RunGit(ctx, network.GitTimeout, checkout, "diff", "--name-only", "--no-renames", "-z", "--", paths.ManifestName, paths.LockfileName)
	if err != nil {
		return "", err
	}
	stagedNames, unstagedNames := strings.Split(staged, "\x00"), strings.Split(unstaged, "\x00")
	var indexed []string
	for entry := range strings.SplitSeq(entries, "\x00") {
		if entry == "" {
			continue
		}
		metadata, name, _ := strings.Cut(entry, "\t")
		if !strings.HasSuffix(metadata, " 0") {
			return "", packRefusal("Resolve unmerged pack files before ejecting")
		}
		indexed = append(indexed, name)
		if slices.Contains(stagedNames, name) && slices.Contains(unstagedNames, name) {
			return "", packRefusal("Preserve staged-only pack changes before ejecting")
		}
	}
	for _, name := range stagedNames {
		if name == "" || slices.Contains(indexed, name) {
			continue
		}
		if _, err := os.Lstat(filepath.Join(checkout, name)); !errors.Is(err, os.ErrNotExist) {
			return "", packRefusal("Preserve staged-only pack changes before ejecting")
		}
	}
	flags, err := network.RunGit(ctx, network.GitTimeout, checkout, "ls-files", "-v", "-z", "--", paths.ManifestName, paths.LockfileName)
	if err != nil {
		return "", err
	}
	for entry := range strings.SplitSeq(flags, "\x00") {
		if entry != "" && !strings.HasPrefix(entry, "H ") {
			return "", packRefusal("Restore normal Git index flags on the pack files before ejecting")
		}
	}
	format, err := network.GitLine(ctx, checkout, "rev-parse", "--show-object-format")
	if err != nil {
		return "", err
	}
	zeros := strings.Repeat("0", 40)
	if format == "sha256" {
		zeros = strings.Repeat("0", 64)
	}
	return "0 " + zeros + "\t" + paths.ManifestName + "\x00" + "0 " + zeros + "\t" + paths.LockfileName + "\x00" + entries, nil
}

func restorePackIndex(ctx context.Context, eject registry.PackEject) error {
	for entry := range strings.SplitSeq(eject.Index, "\x00") {
		if entry == "" {
			continue
		}
		_, name, ok := strings.Cut(entry, "\t")
		if !ok || name != paths.ManifestName && name != paths.LockfileName {
			return errors.New("invalid pack index journal")
		}
	}
	_, err := network.RunGitInput(context.WithoutCancel(ctx), network.GitTimeout, eject.Directory, nil, strings.NewReader(eject.Index), "update-index", "-z", "--index-info")
	return err
}

func (g *Service) ejectPack(ctx context.Context, row state.ProjectPack, head registry.Revision, checkout string, config manifest.AppConfig) error {
	library := g.library
	digest, err := library.CheckPackDestination(head, checkout)
	if err != nil {
		return err
	}
	index, err := EjectIndexSnapshot(ctx, checkout)
	if err != nil {
		return err
	}
	identity, err := network.FolderIdentity(checkout)
	if err != nil {
		return err
	}
	eject := registry.PackEject{Directory: checkout, FolderID: identity, Token: network.RandomToken(), Index: index}
	originalEntries := strings.SplitN(index, "\x00", 3)[2]
	attempted := false
	if err := library.RestorePackEject(row.AgentpackID, head.ID, checkout, digest, eject, func(data []byte) ([]byte, error) {
		return manifest.EditAppConfig(data, config)
	}, func() error {
		current, err := network.RunGit(ctx, network.GitTimeout, checkout, "ls-files", "--stage", "-z", "--", paths.ManifestName, paths.LockfileName)
		if err != nil {
			return err
		}
		if current != originalEntries {
			return registry.ErrPreviewChanged
		}
		attempted = true
		if _, err := network.GitLine(ctx, checkout, "add", "--", paths.ManifestName, paths.LockfileName); err != nil {
			return err
		}
		return g.store.CommitPackEject(ctx, row, eject.Token, config)
	}, func() error {
		if !attempted {
			return nil
		}
		return restorePackIndex(ctx, eject)
	}); err != nil {
		return err
	}
	return g.store.ClearPackEjectReceipt(context.WithoutCancel(ctx), eject.Token)
}

func (g *Service) recoverPackEjects(ctx context.Context) {
	ejects, err := g.library.PendingPackEjects()
	if err != nil {
		RecordPackError(ctx, "read eject journals", errors.New("could not read pack eject journals"))
		return
	}
	for _, eject := range ejects {
		if err := g.RecoverPackEject(ctx, eject); err != nil {
			RecordPackError(ctx, "recover eject", errors.New("could not recover pack eject"))
		}
	}
}

func (g *Service) RecoverPackEject(ctx context.Context, eject registry.PackEject) error {
	return editPackDefinition(ctx, eject.Directory, func(ctx context.Context, _ string) error {
		current, err := network.FolderIdentity(eject.Directory)
		if err != nil || !network.SameFolder(eject.FolderID, current) {
			return registry.ErrPreviewChanged
		}
		committed, err := g.store.PackEjectCommitted(ctx, eject.Token)
		if err != nil {
			return err
		}
		if err := g.library.RecoverPackEject(eject, committed, func() error { return restorePackIndex(ctx, eject) }); err != nil {
			return err
		}
		if committed {
			return g.store.ClearPackEjectReceipt(ctx, eject.Token)
		}
		return nil
	})
}
