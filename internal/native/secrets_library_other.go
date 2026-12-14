//go:build (!linux && !darwin && !windows) || (!amd64 && !arm64)

package native

func InstalledSecretCodec() SecretCodec { return SecretCodec{} }
