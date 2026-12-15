package native

import (
	"crypto/ed25519"
	"crypto/rand"
	"crypto/sha256"
	"encoding/json"
	"encoding/pem"
	"errors"
	"io"
	"os"
	"strings"

	"golang.org/x/crypto/ssh"
)

var ErrGitIdentitySSHInput = errors.New("invalid SSH key input")

type gitIdentitySSHInputError string

func (e gitIdentitySSHInputError) Error() string { return string(e) }
func (e gitIdentitySSHInputError) Unwrap() error { return ErrGitIdentitySSHInput }

// SSHPrivateKey holds key material for the Vault codec and the authorized mesh transfer.
type SSHPrivateKey struct{ value string }

func NewSSHPrivateKey(value string) SSHPrivateKey { return SSHPrivateKey{value: value} }
func (k SSHPrivateKey) Present() bool             { return k.value != "" }
func (k SSHPrivateKey) Digest() [sha256.Size]byte { return sha256.Sum256([]byte(k.value)) }

func (k SSHPrivateKey) WriteLegacyTransfer(w io.Writer) error {
	_, err := io.WriteString(w, k.value)
	return err
}

// SSHPrivateKeyInput implements the browser and CLI's private_key request field.
type SSHPrivateKeyInput struct{ key SSHPrivateKey }

func ReadSSHPrivateKeyInput(path string) (SSHPrivateKeyInput, error) {
	body, err := os.ReadFile(path)
	if err != nil {
		return SSHPrivateKeyInput{}, err
	}
	defer clear(body)
	return SSHPrivateKeyInput{key: NewSSHPrivateKey(string(body))}, nil
}

func (i SSHPrivateKeyInput) MarshalJSON() ([]byte, error) { return json.Marshal(i.key.value) }

func (i *SSHPrivateKeyInput) UnmarshalJSON(body []byte) error {
	return json.Unmarshal(body, &i.key.value)
}

func (i SSHPrivateKeyInput) Parse() (SSHPrivateKey, string, error) { return i.key.Parse() }

func GenerateGitIdentityKey() (SSHPrivateKey, string, error) {
	pub, priv, err := ed25519.GenerateKey(rand.Reader)
	if err != nil {
		return SSHPrivateKey{}, "", err
	}
	defer clear(priv)
	block, err := ssh.MarshalPrivateKey(priv, "")
	if err != nil {
		return SSHPrivateKey{}, "", err
	}
	defer clear(block.Bytes)
	key, err := ssh.NewPublicKey(pub)
	if err != nil {
		return SSHPrivateKey{}, "", err
	}
	body := pem.EncodeToMemory(block)
	defer clear(body)
	return NewSSHPrivateKey(string(body)), strings.TrimSpace(string(ssh.MarshalAuthorizedKey(key))), nil
}

func (k SSHPrivateKey) Parse() (SSHPrivateKey, string, error) {
	input := strings.TrimSpace(strings.ReplaceAll(k.value, "\r\n", "\n")) + "\n"
	body := []byte(input)
	defer clear(body)
	raw, err := ssh.ParseRawPrivateKey(body)
	var passphrase *ssh.PassphraseMissingError
	if errors.As(err, &passphrase) {
		return SSHPrivateKey{}, "", gitIdentitySSHInputError("SSH private keys with a passphrase cannot be used")
	}
	if err != nil {
		return SSHPrivateKey{}, "", gitIdentitySSHInputError("enter a valid SSH private key")
	}
	signer, err := ssh.NewSignerFromKey(raw)
	if err != nil {
		return SSHPrivateKey{}, "", gitIdentitySSHInputError("unsupported SSH private key")
	}
	return NewSSHPrivateKey(input), strings.TrimSpace(string(ssh.MarshalAuthorizedKey(signer.PublicKey()))), nil
}

func SSHKeyFingerprint(public string) string {
	key, _, _, _, err := ssh.ParseAuthorizedKey([]byte(public))
	if err != nil {
		return ""
	}
	return ssh.FingerprintSHA256(key)
}
