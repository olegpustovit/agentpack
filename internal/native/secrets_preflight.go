package native

import (
	"encoding/hex"
	"errors"
	"fmt"
	"io"
	"path/filepath"
)

const meshKeyFilename = "mesh.key"

// LoadMeshSecretKey reads a separately provisioned key beneath a trusted,
// absolute agentpack home. It opens the file read-only and creates no fallback.
func LoadMeshSecretKey(home string) (*[32]byte, error) {
	if !filepath.IsAbs(home) {
		return nil, errors.New("mesh secret key requires an absolute agentpack home")
	}
	file, err := openMeshSecretKey(filepath.Join(home, "vault-keys"))
	if err != nil {
		return nil, fmt.Errorf("open local mesh secret key: %w", err)
	}
	defer file.Close()
	var input [33]byte
	defer clear(input[:])
	n, err := io.ReadFull(file, input[:])
	if n != 32 || !errors.Is(err, io.ErrUnexpectedEOF) {
		return nil, errors.New("mesh secret key must contain exactly 32 raw bytes")
	}
	key := [32]byte(input[:32])
	if key == ([32]byte{}) {
		return nil, errors.New("mesh secret key is all zeros")
	}
	return &key, nil
}

// SecretCapability can be sent in an authenticated peer handshake. Its ID is
// the lowercase hex key fingerprint from the sealed record header.
type SecretCapability struct {
	Version uint8  `json:"version"`
	KeyID   string `json:"key_id"`
}

// MeshSecretCapability advertises readiness only once the gateway can read
// sealed rows through its configured storage path, including Go rollback.
func MeshSecretCapability(key *[32]byte, readerReady bool) SecretCapability {
	if !readerReady || key == nil || *key == ([32]byte{}) {
		return SecretCapability{}
	}
	header := secretHeader(key)
	return SecretCapability{Version: header[0], KeyID: hex.EncodeToString(header[1:])}
}

// CheckSecretWritePreflight requires a fresh, verified handshake from every
// enrolled remote peer. The caller must fence enrollment and writer activation
// against the same authoritative membership snapshot.
func CheckSecretWritePreflight(local SecretCapability, enrolled []string, verified map[string]SecretCapability) error {
	id, err := hex.DecodeString(local.KeyID)
	if local.Version != secretFormatVersion || err != nil || len(id) != secretHeaderSize-1 || hex.EncodeToString(id) != local.KeyID {
		return errors.New("local sealed secret reader is unavailable")
	}
	for _, peer := range enrolled {
		if verified[peer] != local {
			return fmt.Errorf("peer %q has no matching sealed secret reader", peer)
		}
	}
	return nil
}
