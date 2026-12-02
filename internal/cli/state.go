package cli

import (
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"path/filepath"

	"github.com/olegpustovit/agentpack/internal/paths"
	"github.com/olegpustovit/agentpack/internal/state"
	"github.com/spf13/cobra"
)

func runStateSelfcheck(command *cobra.Command, _ []string) (err error) {
	dir, err := os.MkdirTemp("", "agentpack-state-selfcheck-*")
	if err != nil {
		return err
	}
	defer os.RemoveAll(dir)
	store, err := state.Open(dir)
	if err != nil {
		return err
	}
	defer func() { err = errors.Join(err, store.Close()) }()
	ctx := command.Context()
	var mode string
	if err := store.Reader.QueryRowContext(ctx, "PRAGMA journal_mode").Scan(&mode); err != nil {
		return fmt.Errorf("check SQLite WAL mode: %w", err)
	}
	if mode != "wal" {
		return fmt.Errorf("SQLite journal mode %q, want wal", mode)
	}
	if err := store.Mesh().SetSetting(ctx, "selfcheck", "ok"); err != nil {
		return err
	}
	site, err := store.SiteID(ctx)
	if err != nil {
		return err
	}
	page, seq, err := store.Replicator().LogPage(ctx, site, 0, 4096)
	if err != nil {
		return err
	}
	var changes []state.Change
	if err := json.Unmarshal(page, &changes); err != nil {
		return err
	}
	peer, err := state.Open(filepath.Join(dir, "peer"))
	if err != nil {
		return err
	}
	defer func() { err = errors.Join(err, peer.Close()) }()
	rejected, err := peer.Replicator().ApplyLog(ctx, changes, site, seq)
	if err != nil {
		return err
	}
	value, err := peer.Mesh().Setting(ctx, "selfcheck")
	if err != nil {
		return err
	}
	if len(rejected) != 0 || value != "ok" {
		return errors.New("state self-check failed to replicate a field")
	}

	_, err = fmt.Fprintln(command.OutOrStdout(), "ok")
	return err
}

func runStateCutoverStatus(command *cobra.Command, _ []string) error {
	home, err := paths.UserAgentpackHome()
	if err != nil {
		return err
	}
	legacy, err := state.LegacyCutoverPending(command.Context(), home)
	if err != nil {
		return err
	}
	status := "current"
	if legacy {
		status = "legacy"
	}
	_, err = fmt.Fprintln(command.OutOrStdout(), status)
	return err
}
