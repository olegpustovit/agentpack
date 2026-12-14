package gateway

import (
	"context"
	"encoding/json"
	"errors"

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

func openSealedGitIdentity(codec vaultCodec, account, id string, value []byte) (state.GitIdentitySecret, error) {
	var cell sealedGitIdentity
	var secret state.GitIdentitySecret
	if json.Unmarshal(value, &cell) != nil {
		return secret, errors.New("invalid sealed git identity")
	}
	if err := codec.open(gitIdentityRecord(account, id), cell.vaultEnvelope, &secret); err != nil {
		return state.GitIdentitySecret{}, err
	}
	if cell.Generation != secret.Generation {
		return state.GitIdentitySecret{}, errors.New("invalid sealed git identity generation")
	}
	return secret, nil
}

func sealGitIdentity(codec vaultCodec, account, id string, previous []byte, next state.GitIdentitySecret) ([]byte, error) {
	var preceding vaultEnvelope
	// The repository already authenticated the previous value in this transaction.
	if previous != nil && json.Unmarshal(previous, &preceding) != nil {
		return nil, errors.New("invalid previous git identity envelope")
	}
	envelope, err := codec.seal(gitIdentityRecord(account, id), preceding.Revision, next)
	if err != nil {
		return nil, err
	}
	return json.Marshal(sealedGitIdentity{vaultEnvelope: envelope, Generation: next.Generation,
		SSHPublic: next.SSHPublic, GHLogin: next.GHLogin, GHVerifiedEmails: next.GHVerifiedEmails, GHNoreply: next.GHNoreply,
		GHScopes: next.GHScopes, GHSSHAliases: next.GHSSHAliases, KeyOnGitHub: next.KeyOnGitHub, GHConnected: validGitHubToken(next.GHToken)})
}

func (g *Gateway) gitCredentials() state.Credentials {
	return g.store.Credentials().WithGitIdentityCodec(state.GitIdentityCodec{
		Open: func(account, id string, cell []byte) (state.GitIdentitySecret, error) {
			var secret state.GitIdentitySecret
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
			Open: func(account, id string, cell []byte) (state.GitIdentitySecret, error) {
				return openSealedGitIdentity(*codec, account, id, cell)
			},
			Seal: func(account, id string, previous []byte, next state.GitIdentitySecret) ([]byte, error) {
				return sealGitIdentity(*codec, account, id, previous, next)
			},
		})
		return write(creds, true)
	})
}

func (g *Gateway) updateGitIdentitySecret(ctx context.Context, account, id string, edit func(*state.GitIdentitySecret) error) error {
	return g.withGitIdentityWriter(ctx, func(creds state.Credentials, _ bool) error {
		return creds.UpdateGitIdentitySecret(ctx, account, id, edit)
	})
}
