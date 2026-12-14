package native

import (
	"bytes"
	"context"
	"crypto/sha256"
	"encoding/json"
	"errors"
	"io"
	"os"
	"path/filepath"
	"time"

	"github.com/olegpustovit/agentpack/internal/paths"
)

const agentCredentialLimit = 1 << 20

// AgentSignIn carries a local file or published sign-in with its bytes private.
// A published revision with no credential is a sign-out.
type AgentSignIn struct {
	data     []byte
	Rev      int64
	Modified int64
	Node     string
}

type agentSignInWire struct {
	Data     []byte `json:"data,omitempty"`
	Rev      int64  `json:"rev,omitempty"`
	Modified int64  `json:"modified"`
	Node     string `json:"node,omitempty"`
}

func DecodeAgentSignIn(value []byte) (AgentSignIn, error) {
	var wire agentSignInWire
	if json.Unmarshal(value, &wire) != nil {
		clear(wire.Data)
		return AgentSignIn{}, errors.New("invalid agent sign-in")
	}
	return AgentSignIn{data: wire.Data, Rev: wire.Rev, Modified: wire.Modified, Node: wire.Node}, nil
}

// WriteLegacy passes the original wire cell to the credential repository.
func (s AgentSignIn) WriteLegacy(write func([]byte) error) error {
	body, err := json.Marshal(agentSignInWire{Data: s.data, Rev: s.Rev, Modified: s.Modified, Node: s.Node})
	if err != nil {
		return err
	}
	defer clear(body)
	return write(body)
}

func (c SecretCodec) OpenAgentSignIn(record SecretRecord, key *[32]byte, envelope []byte) (AgentSignIn, error) {
	var signIn AgentSignIn
	_, err := c.openRecord(record, key, envelope, func(body []byte) error {
		var err error
		signIn, err = DecodeAgentSignIn(body)
		return err
	})
	if err != nil {
		return AgentSignIn{}, err
	}
	return signIn, nil
}

func (c SecretCodec) SealAgentSignIn(record SecretRecord, key *[32]byte, signIn AgentSignIn) (envelope []byte, signedIn bool, err error) {
	err = signIn.WriteLegacy(func(body []byte) error {
		var err error
		envelope, err = c.Seal(record, key, body)
		return err
	})
	return envelope, len(signIn.data) != 0, err
}

// ReadAgentSignIn returns a usable snapshot for a missing or valid file. The
// caller leaves oversized, nonregular, and partially written files alone.
func ReadAgentSignIn(path string) (AgentSignIn, bool, error) {
	info, err := os.Stat(path)
	if errors.Is(err, os.ErrNotExist) {
		return AgentSignIn{}, true, nil
	}
	if err != nil {
		return AgentSignIn{}, false, err
	}
	if !info.Mode().IsRegular() || info.Size() > agentCredentialLimit || info.ModTime().UnixMilli() < 0 {
		return AgentSignIn{}, false, nil
	}
	file, err := os.Open(path)
	if err != nil {
		return AgentSignIn{}, false, err
	}
	defer file.Close()
	data, err := io.ReadAll(io.LimitReader(file, agentCredentialLimit+1))
	if err != nil || len(data) > agentCredentialLimit || !json.Valid(data) {
		return AgentSignIn{}, false, err
	}
	return AgentSignIn{data: data}, true, nil
}

func (s AgentSignIn) Present() bool               { return s.data != nil }
func (s AgentSignIn) Digest() [sha256.Size]byte   { return sha256.Sum256(s.data) }
func (s AgentSignIn) Same(other AgentSignIn) bool { return bytes.Equal(s.data, other.data) }

func (s AgentSignIn) Valid(check func([]byte) bool) bool {
	return s.Present() && (check == nil || check(s.data))
}

func (s AgentSignIn) HasFields() bool {
	var credential map[string]json.RawMessage
	return s.Present() && json.Unmarshal(s.data, &credential) == nil && len(credential) > 0
}

func (s AgentSignIn) Freshness(check func([]byte) time.Time) time.Time {
	if !s.Present() || check == nil {
		return time.Time{}
	}
	return check(s.data)
}

func (s AgentSignIn) Refresh(ctx context.Context, refresh func(context.Context, []byte, time.Duration) ([]byte, error), late time.Duration) (AgentSignIn, error) {
	data, err := refresh(ctx, s.data, late)
	return AgentSignIn{data: data}, err
}

// Inspect supplies a file to a harness whose credential format it owns.
func (s AgentSignIn) Inspect(inspect func([]byte)) {
	if s.Present() {
		inspect(s.data)
	}
}

// Install replaces the local file only if it still matches the snapshot the
// caller reconciled, so a credential written by the harness wins the race.
func (s AgentSignIn) Install(path string, expected AgentSignIn, backup bool) (bool, error) {
	if err := os.MkdirAll(filepath.Dir(path), 0o700); err != nil {
		return false, err
	}
	if backup && expected.Present() {
		if err := paths.WriteAtomic(path+".bak", expected.data, 0o600); err != nil {
			return false, err
		}
	}
	current, err := os.ReadFile(path)
	if err != nil && !errors.Is(err, os.ErrNotExist) {
		return false, err
	}
	if !bytes.Equal(current, expected.data) {
		return false, nil
	}
	if err := paths.WriteAtomic(path, s.data, 0o600); err != nil {
		return false, err
	}
	return true, nil
}
