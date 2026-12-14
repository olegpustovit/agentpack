//go:build (!linux && !darwin && !windows) || (!amd64 && !arm64)

package agy

func nativePlan(uint32, ...string) []string { return nil }
