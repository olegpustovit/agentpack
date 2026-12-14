//go:build (!linux && !darwin && !windows) || (!amd64 && !arm64)

package agy

func nativeACPArguments(bool) []string { return nil }
