package native

import (
	"encoding/json"
	"errors"
	"net/mail"
	"strings"
)

// GitIdentitySecret keeps the SSH private key and GitHub token opaque throughout identity edits.
type GitIdentitySecret struct {
	SSHPrivate       SSHPrivateKey `json:"-"`
	SSHPublic        string        `json:"ssh_public,omitempty"`
	GHToken          GitHubToken   `json:"-"`
	GHLogin          string        `json:"gh_login,omitempty"`
	GHVerifiedEmails []string      `json:"gh_verified_emails,omitempty"`
	GHNoreply        string        `json:"gh_noreply,omitempty"`
	GHScopes         []string      `json:"gh_scopes,omitempty"`
	GHSSHAliases     []string      `json:"gh_ssh_aliases,omitempty"`
	KeyOnGitHub      bool          `json:"key_on_github,omitempty"`
	Generation       int64         `json:"generation"`
}

// The leading fields preserve the original order in the legacy and sealed payload.
type gitIdentityCell struct {
	SSHPrivate string `json:"ssh_private,omitempty"`
	SSHPublic  string `json:"ssh_public,omitempty"`
	GHToken    string `json:"gh_token,omitempty"`
	*GitIdentitySecret
}

func (s GitIdentitySecret) EncodeLegacyCell() ([]byte, error) {
	return json.Marshal(gitIdentityCell{s.SSHPrivate.value, s.SSHPublic, s.GHToken.value, &s})
}

func DecodeLegacyGitIdentitySecret(body []byte) (GitIdentitySecret, error) {
	var secret GitIdentitySecret
	cell := gitIdentityCell{GitIdentitySecret: &secret}
	if json.Unmarshal(body, &cell) != nil {
		return GitIdentitySecret{}, errors.New("unreadable git identity secret")
	}
	secret.SSHPrivate, secret.SSHPublic, secret.GHToken = NewSSHPrivateKey(cell.SSHPrivate), cell.SSHPublic, NewGitHubToken(cell.GHToken)
	return secret, nil
}

func (c SecretCodec) SealGitIdentitySecret(record SecretRecord, key *[32]byte, secret GitIdentitySecret) ([]byte, error) {
	body, err := secret.EncodeLegacyCell()
	if err != nil {
		return nil, err
	}
	defer clear(body)
	return c.Seal(record, key, body)
}

func (c SecretCodec) OpenGitIdentitySecret(record SecretRecord, key *[32]byte, envelope []byte, generation int64) (GitIdentitySecret, error) {
	var secret GitIdentitySecret
	_, err := c.openRecord(record, key, envelope, func(body []byte) error {
		decoded, err := DecodeLegacyGitIdentitySecret(body)
		if err != nil {
			return errors.New("invalid sealed credential payload")
		}
		if decoded.Generation != generation {
			return errors.New("invalid sealed git identity generation")
		}
		secret = decoded
		return nil
	})
	if err != nil {
		return GitIdentitySecret{}, err
	}
	return secret, nil
}

func ValidGitIdentityText(value string) bool {
	return value != "" && len(value) <= 254 && !strings.ContainsAny(value, "\r\n\x00")
}

func ValidGitIdentityEmail(value string) bool {
	if !ValidGitIdentityText(value) {
		return false
	}
	address, err := mail.ParseAddress(value)
	return err == nil && address.Address == value
}
