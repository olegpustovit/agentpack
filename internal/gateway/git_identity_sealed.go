package gateway

import (
	"context"
	"encoding/json"
	"errors"
	"math"

	"github.com/olegpustovit/agentpack/internal/native"
	"github.com/olegpustovit/agentpack/internal/state"
)

type sealedGitIdentity struct {
	vaultEnvelope
	Generation       int64    `json:"generation"`
	SSHPublic        string   `json:"ssh_public,omitempty"`
	GHLogin          string   `json:"gh_login,omitempty"`
	GHVerifiedEmails []string `json:"gh_verified_emails,omitempty"`
	GHNoreply        string   `json:"gh_noreply,omitempty"`
	GHScopes         []string `json:"gh_scopes,omitempty"`
	GHSSHAliases     []string `json:"gh_ssh_aliases,omitempty"`
	KeyOnGitHub      bool     `json:"key_on_github,omitempty"`
	GHConnected      bool     `json:"gh_connected"`
}

func gitIdentityRecord(account, id string) native.SecretRecord {
	return native.SecretRecord{Table: "git_identities", Account: account, Row: id}
}

func (g *Gateway) gitIdentityDeliveryReader(account string) func(string, []byte) (native.GitIdentityDelivery, error) {
	return func(id string, value []byte) (native.GitIdentityDelivery, error) {
		var cell sealedGitIdentity
		if json.Unmarshal(value, &cell) != nil {
			return native.GitIdentityDelivery{}, errors.New("invalid sealed git identity")
		}
		if cell.Format != vaultSealFormat || cell.Revision == 0 {
			return native.GitIdentityDelivery{}, errors.New("invalid sealed credential format or revision")
		}
		record := gitIdentityRecord(account, id)
		record.Revision = cell.Revision
		var delivery native.GitIdentityDelivery
		err := g.withVaultReader(func(codec vaultCodec) error {
			var err error
			delivery, err = codec.codec.OpenGitIdentityDelivery(record, codec.key, cell.Payload, cell.Generation)
			return err
		})
		return delivery, err
	}
}

func openSealedGitIdentity(codec vaultCodec, account, id string, value []byte) (native.GitIdentitySecret, error) {
	var cell sealedGitIdentity
	var secret native.GitIdentitySecret
	if json.Unmarshal(value, &cell) != nil {
		return secret, errors.New("invalid sealed git identity")
	}
	if cell.Format != vaultSealFormat || cell.Revision == 0 {
		return secret, errors.New("invalid sealed credential format or revision")
	}
	record := gitIdentityRecord(account, id)
	record.Revision = cell.Revision
	return codec.codec.OpenGitIdentitySecret(record, codec.key, cell.Payload, cell.Generation)
}

func sealGitIdentity(codec vaultCodec, account, id string, previous []byte, next native.GitIdentitySecret) ([]byte, error) {
	var preceding vaultEnvelope
	// The repository already authenticated the previous value in this transaction.
	if previous != nil && json.Unmarshal(previous, &preceding) != nil {
		return nil, errors.New("invalid previous git identity envelope")
	}
	if preceding.Revision == math.MaxUint64 {
		return nil, errors.New("sealed credential revision exhausted")
	}
	record := gitIdentityRecord(account, id)
	record.Revision = preceding.Revision + 1
	payload, err := codec.codec.SealGitIdentitySecret(record, codec.key, next)
	if err != nil {
		return nil, err
	}
	return json.Marshal(sealedGitIdentity{vaultEnvelope: vaultEnvelope{Format: vaultSealFormat, Revision: record.Revision, Payload: payload}, Generation: next.Generation,
		SSHPublic: next.SSHPublic, GHLogin: next.GHLogin, GHVerifiedEmails: next.GHVerifiedEmails, GHNoreply: next.GHNoreply,
		GHScopes: next.GHScopes, GHSSHAliases: next.GHSSHAliases, KeyOnGitHub: next.KeyOnGitHub, GHConnected: next.GHToken.Valid()})
}

func (g *Gateway) gitCredentials() state.Credentials {
	return g.store.Credentials().WithGitIdentityCodec(state.GitIdentityCodec{
		Open: func(account, id string, cell []byte) (native.GitIdentitySecret, error) {
			var secret native.GitIdentitySecret
			err := g.withVaultReader(func(codec vaultCodec) error {
				var err error
				secret, err = openSealedGitIdentity(codec, account, id, cell)
				return err
			})
			return secret, err
		},
	})
}

func (g *Gateway) withGitIdentityWriter(ctx context.Context, write func(state.Credentials, bool) error) error {
	return g.withVaultWriter(ctx, func(codec *vaultCodec) error {
		if codec == nil {
			return write(g.gitCredentials(), false)
		}
		creds := g.store.Credentials().WithGitIdentityCodec(state.GitIdentityCodec{
			Open: func(account, id string, cell []byte) (native.GitIdentitySecret, error) {
				return openSealedGitIdentity(*codec, account, id, cell)
			},
			Seal: func(account, id string, previous []byte, next native.GitIdentitySecret) ([]byte, error) {
				return sealGitIdentity(*codec, account, id, previous, next)
			},
		})
		return write(creds, true)
	})
}

func (g *Gateway) updateGitIdentitySecret(ctx context.Context, account, id string, edit func(*native.GitIdentitySecret) error) error {
	return g.withGitIdentityWriter(ctx, func(creds state.Credentials, _ bool) error {
		return creds.UpdateGitIdentitySecret(ctx, account, id, edit)
	})
}
