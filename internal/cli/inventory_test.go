package cli

import (
	"os"
	"slices"
	"strings"
	"testing"

	"github.com/spf13/cobra"
	"github.com/spf13/pflag"
)

// The command and flag list behind docs/research/rust-host-parity.md. Regenerate with
// scripts/host-parity.py --write.
func TestCommandInventory(t *testing.T) {
	code := 0
	var lines []string
	var walk func(*cobra.Command)
	walk = func(command *cobra.Command) {
		path := command.CommandPath()
		hidden := ""
		if command.Hidden {
			hidden = " (hidden)"
		}
		lines = append(lines, path+hidden)
		for _, alias := range command.Aliases {
			lines = append(lines, strings.TrimSuffix(path, command.Name())+alias+" (alias)")
		}
		command.LocalFlags().VisitAll(func(flag *pflag.Flag) {
			lines = append(lines, path+" --"+flag.Name)
		})
		for _, child := range command.Commands() {
			walk(child)
		}
	}
	walk(Runner{}.rootCommand(nil, &code))
	slices.Sort(lines)
	got := strings.Join(lines, "\n") + "\n"
	const golden = "testdata/commands.txt"
	if os.Getenv("AGENTPACK_UPDATE_HOST_INVENTORY") == "1" {
		if err := os.MkdirAll("testdata", 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(golden, []byte(got), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	want, err := os.ReadFile(golden)
	if err != nil {
		t.Fatal(err)
	}
	if got != strings.ReplaceAll(string(want), "\r\n", "\n") {
		t.Errorf("commands changed; run scripts/host-parity.py --write and give new rows a Rust status:\ngot:\n%s", got)
	}
}
