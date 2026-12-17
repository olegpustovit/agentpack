package cli

import (
	"fmt"
	"slices"

	"github.com/olegpustovit/agentpack/internal/harness"
	"github.com/olegpustovit/agentpack/internal/native"
	"github.com/spf13/cobra"
)

func (runner Runner) libCommand() *cobra.Command {
	root := &cobra.Command{Use: "lib", Short: "Manage optional native libraries"}
	libraries := []string{"pm", "db", "secrets", "codemode"}
	for _, target := range harness.AllTargets() {
		libraries = append(libraries, "harness_"+string(target))
	}
	root.AddCommand(&cobra.Command{
		Use: "upgrade LIBRARY VERSION", Short: "Install a pinned native library release",
		Args:      cobra.ExactArgs(2),
		ValidArgs: libraries,
		RunE: func(command *cobra.Command, args []string) error {
			if !slices.Contains(libraries, args[0]) {
				return fmt.Errorf("unknown native library %q", args[0])
			}
			if err := native.UpgradeLibrary(command.Context(), args[0], args[1]); err != nil {
				return err
			}
			_, err := fmt.Fprintf(command.OutOrStdout(), "Installed libap_%s %s for new processes\n", args[0], args[1])
			return err
		},
	})
	return root
}
