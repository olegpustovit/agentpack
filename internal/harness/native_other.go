//go:build (!linux && !darwin && !windows) || (!amd64 && !arm64)

package harness

func NativePlanFor(Target) func(uint32, ...string) []string {
	return func(uint32, ...string) []string { return nil }
}
