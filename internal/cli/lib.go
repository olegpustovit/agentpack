package cli

import (
	"fmt"

	"github.com/olegpustovit/agentpack/internal/native"
	"github.com/spf13/cobra"
)

func (runner Runner) libCommand() *cobra.Command {
	root := &cobra.Command{Use: "lib", Short: "Manage optional native libraries"}
	root.AddCommand(&cobra.Command{
		Use: "upgrade pm VERSION", Short: "Install a pinned package-manager library release",
		Args:      cobra.ExactArgs(2),
		ValidArgs: []string{"pm"},
		RunE: func(command *cobra.Command, args []string) error {
			if args[0] != "pm" {
				return fmt.Errorf("unknown native library %q", args[0])
			}
			if err := native.UpgradePM(command.Context(), args[1]); err != nil {
				return err
			}
			_, err := fmt.Fprintf(command.OutOrStdout(), "Installed libap_pm %s for new processes\n", args[1])
			return err
		},
	})
	return root
}
