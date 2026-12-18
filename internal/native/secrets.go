package native

import (
	"crypto/rand"
	"crypto/sha256"
	"crypto/subtle"
	"encoding/binary"
	"encoding/hex"
	"errors"

	"golang.org/x/crypto/chacha20poly1305"
)

const (
	secretPut                = 3
	secretGet                = 4
	secretKeychainModified   = 5
	secretOAuthAuthorization = 6
	secretGitHubRedaction    = 7
	secretMCPEnvironment     = 8
	secretMCPHeaders         = 9
	secretMCPVaultScreen     = 10
	secretAgentSignInDecode  = 11
	secretGitDelivery        = 12
	secretOAuthDelivery      = 13
	secretStaticMCPDelivery  = 14
	secretCredentialScreen   = 15
	secretFormatVersion      = 1
	secretHeaderSize         = 1 + 16
)

// SecretRecord identifies an immutable version of a replicated credential.
// Row is the canonical primary key within Table and Account.
type SecretRecord struct {
	Table, Account, Row string
	Revision            uint64
}

// SecretCodec binds the optional Secrets ABI. The zero value uses Go and can
// read native sealed writes during rollback. The caller supplies the mesh key
// for record operations and dispatches legacy rows using their format field.
type SecretCodec struct {
	callRecord         func(op uint32, payload, key, nonce, aad []byte, use func([]byte) error) error
	keychainModified   func([]byte) ([]byte, bool)
	oauthAuthorization func(kind, access string) (string, error)
	githubRedaction    func(value, token string) (string, error)
	mcpEnvironment     func(name, value string) (string, error)
	mcpHeaders         func(MCPBridgeHeaders) ([]byte, error)
	mcpVaultScreen     func(data []byte, sent [][]byte) (bool, error)
	credentialScreen   func(string) (bool, error)
	agentSignInDecode  func([]byte) ([]byte, error)
	gitDelivery        func(payload, key, aad []byte, generation int64) (GitIdentityDelivery, bool, error)
	oauthDelivery      func(payload, key, aad []byte, generation int64) (OAuthDelivery, bool, error)
	staticMCPDelivery  func(payload, key, aad []byte, generation int64) (StaticMCPDelivery, bool, error)
}

// Seal returns version || key ID || nonce || ciphertext || tag.
func (c SecretCodec) Seal(record SecretRecord, key *[32]byte, plaintext []byte) ([]byte, error) {
	header, aad, err := secretContext(record, key)
	if err != nil {
		return nil, err
	}
	var nonce [chacha20poly1305.NonceSizeX]byte
	if _, err := rand.Read(nonce[:]); err != nil {
		return nil, err
	}
	if c.callRecord != nil {
		var sealed []byte
		err := c.callRecord(secretPut, plaintext, key[:], nonce[:], aad, func(body []byte) error {
			sealed = append(header[:], body...)
			return nil
		})
		if err != nil {
			return nil, err
		}
		return sealed, nil
	}
	aead, err := chacha20poly1305.NewX(key[:])
	if err != nil {
		return nil, err
	}
	return aead.Seal(append(header[:], nonce[:]...), nonce[:], plaintext, aad), nil
}

func validSecretEnvelope(envelope []byte) bool {
	return len(envelope) >= secretHeaderSize+chacha20poly1305.NonceSizeX+chacha20poly1305.Overhead && envelope[0] == secretFormatVersion
}

// SealedSecretCapability identifies the reader needed for an envelope, without opening it.
func SealedSecretCapability(envelope []byte) (SecretCapability, error) {
	if !validSecretEnvelope(envelope) {
		return SecretCapability{}, errors.New("invalid sealed secret envelope")
	}
	return SecretCapability{Version: envelope[0], KeyID: hex.EncodeToString(envelope[1:secretHeaderSize])}, nil
}

func (c SecretCodec) Open(record SecretRecord, key *[32]byte, envelope []byte) ([]byte, error) {
	return c.openRecord(record, key, envelope, nil)
}

// openRecord passes temporary plaintext to use when set. The callback must not
// retain the slice. With no callback, the caller owns the returned plaintext.
func (c SecretCodec) openRecord(record SecretRecord, key *[32]byte, envelope []byte, use func([]byte) error) ([]byte, error) {
	body, aad, err := sealedRecordInput(record, key, envelope)
	if err != nil {
		return nil, err
	}
	if c.callRecord != nil {
		var owned []byte
		if use == nil {
			use = func(plaintext []byte) error {
				owned = append([]byte(nil), plaintext...)
				return nil
			}
		}
		err := c.callRecord(secretGet, body, key[:], nil, aad, use)
		return owned, err
	}
	aead, err := chacha20poly1305.NewX(key[:])
	if err != nil {
		return nil, err
	}
	plaintext, err := aead.Open(nil, body[:chacha20poly1305.NonceSizeX], body[chacha20poly1305.NonceSizeX:], aad)
	if err != nil || use == nil {
		return plaintext, err
	}
	defer clear(plaintext)
	return nil, use(plaintext)
}

func sealedRecordInput(record SecretRecord, key *[32]byte, envelope []byte) (body, aad []byte, err error) {
	if !validSecretEnvelope(envelope) {
		return nil, nil, errors.New("invalid sealed secret envelope")
	}
	header, aad, err := secretContext(record, key)
	if err != nil {
		return nil, nil, err
	}
	if subtle.ConstantTimeCompare(envelope[:secretHeaderSize], header[:]) != 1 {
		return nil, nil, errors.New("sealed secret key unavailable")
	}
	return envelope[secretHeaderSize:], aad, nil
}

func secretContext(record SecretRecord, key *[32]byte) ([secretHeaderSize]byte, []byte, error) {
	var header [secretHeaderSize]byte
	if key == nil || *key == ([32]byte{}) {
		return header, nil, errors.New("mesh secret key unavailable")
	}
	if record.Table == "" || record.Account == "" || record.Row == "" {
		return header, nil, errors.New("incomplete sealed secret identity")
	}
	header = secretHeader(key)
	aad := append([]byte("agentpack:mesh-secret\x00"), header[:]...)
	for _, field := range [...]string{record.Table, record.Account, record.Row} {
		aad = binary.AppendUvarint(aad, uint64(len(field)))
		aad = append(aad, field...)
	}
	return header, binary.AppendUvarint(aad, record.Revision), nil
}

func secretHeader(key *[32]byte) [secretHeaderSize]byte {
	id := sha256.Sum256(key[:])
	header := [secretHeaderSize]byte{secretFormatVersion}
	copy(header[1:], id[:])
	return header
}
