//go:build (!linux && !darwin && !windows) || (!amd64 && !arm64)

package native

func TreeDigest(string) (string, error) { return "", nil }
