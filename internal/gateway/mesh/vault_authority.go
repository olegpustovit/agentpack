package mesh

import (
	"context"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"slices"
	"time"

	"github.com/olegpustovit/agentpack/internal/native"
	"github.com/olegpustovit/agentpack/internal/registry"
	"github.com/olegpustovit/agentpack/internal/state"
	"github.com/olegpustovit/agentpack/internal/vaultfence"
)

// VaultAuthority couples the pinned mesh client with the local credential journal.
type VaultAuthority struct {
	client  *vaultfence.Client
	store   *state.Store
	library *registry.Store
}

func ResolveVaultAuthority(ctx context.Context, store *state.Store, library *registry.Store) (*VaultAuthority, error) {
	staged, err := registry.StagedVaultAuthority(ctx, store)
	if err != nil || !staged {
		return nil, err
	}
	if library == nil {
		return nil, vaultfence.ErrUnavailable
	}
	client, err := library.VaultAuthority(ctx)
	if err != nil {
		return nil, err
	}
	if client == nil {
		return nil, vaultfence.ErrUnavailable
	}
	return &VaultAuthority{client: client, store: store, library: library}, nil
}

// RequireLegacyVaultProvider guards provider calls without a recovery protocol.
func RequireLegacyVaultProvider(ctx context.Context, store *state.Store) error {
	staged, err := registry.StagedVaultAuthority(ctx, store)
	if err == nil && staged {
		return vaultfence.ErrDenied
	}
	return err
}

func (a *VaultAuthority) Fingerprint() string {
	pin := a.client.Pin()
	return hex.EncodeToString(pin[:])
}

func (a *VaultAuthority) ReaderFingerprint(capability native.SecretCapability) string {
	if !a.allows(capability) {
		return ""
	}
	return a.Fingerprint()
}

func (a *VaultAuthority) allows(capability native.SecretCapability) bool {
	return a.client.Reader() == (vaultfence.Reader{SecretCapability: capability, Revision: VaultReaderRevision})
}

func (a *VaultAuthority) ServeHistory(ctx context.Context, peer string, capability native.SecretCapability) error {
	if !a.allows(capability) {
		return vaultfence.ErrDenied
	}
	return a.client.Serve(ctx, peer)
}

func (a *VaultAuthority) Write(ctx context.Context, capability native.SecretCapability, write func() error) error {
	if !a.allows(capability) {
		return vaultfence.ErrDenied
	}
	return a.client.Run(ctx, vaultfence.NewOperation(vaultfence.Write, "vault", 0), write)
}

// ConvertMCP reserves membership while checking peer state and sealing the agreed row.
func (a *VaultAuthority) ConvertMCP(ctx context.Context, capability native.SecretCapability, credential string, check func([]string) error, commit func() error) error {
	if !a.allows(capability) {
		return vaultfence.ErrDenied
	}
	grant, err := a.client.Begin(ctx, vaultfence.NewOperation(vaultfence.Write, "mcp-conversion:"+credential, 0))
	if err != nil {
		return err
	}
	cancelGrant := func(cause error) error {
		cleanup, cancel := context.WithTimeout(context.WithoutCancel(ctx), 5*time.Second)
		defer cancel()
		return errors.Join(cause, a.client.Cancel(cleanup, grant))
	}
	nodes, err := enrolledVaultNodes(a.library, a.client.Actor())
	if err == nil {
		nodes = slices.DeleteFunc(nodes, func(node string) bool { return node == a.client.Actor() })
		err = check(nodes)
	}
	if err != nil {
		return cancelGrant(err)
	}
	if err := a.client.Start(ctx, grant); err != nil {
		return cancelGrant(err)
	}
	err = commit()
	if err != nil && !errors.Is(err, state.ErrMCPConversionChanged) {
		return err
	}
	cleanup, cancel := context.WithTimeout(context.WithoutCancel(ctx), 5*time.Second)
	defer cancel()
	return errors.Join(err, a.client.Finish(cleanup, grant))
}

// RotateMCP journals dispatch before contacting the provider and authorizes publication again afterward.
func (a *VaultAuthority) RotateMCP(ctx context.Context, capability native.SecretCapability, credential string, generation int64, dispatch func() error, commit func(state.MCPRotation) error) error {
	if !a.allows(capability) {
		return vaultfence.ErrDenied
	}
	grant, err := a.client.Begin(ctx, vaultfence.NewOperation(vaultfence.Rotation, "mcp:"+credential, generation))
	if err != nil {
		return err
	}
	c := a.store.Credentials()
	reservation, err := c.ReserveMCPRotationForOperation(ctx, credential, generation, grant.Epoch, grant.ID)
	if err != nil {
		return errors.Join(err, a.client.Cancel(ctx, grant))
	}
	if err := a.client.Start(ctx, grant); err != nil {
		if cancelErr := a.client.Cancel(ctx, grant); cancelErr != nil {
			return errors.Join(err, cancelErr)
		}
		return errors.Join(err, c.CancelMCPRotation(ctx, reservation))
	}
	if err := c.DispatchMCPRotation(ctx, reservation); err != nil {
		return err
	}
	if err := dispatch(); err != nil {
		return errors.New("staged MCP rotation has an unknown provider outcome")
	}
	if err := a.client.Authorize(ctx, grant); err != nil {
		return err
	}
	if err := commit(reservation); err != nil {
		return err
	}
	return a.client.Finish(ctx, grant)
}

// FinishCommittedMCP releases only the original grant proven by a local commit receipt.
func (a *VaultAuthority) FinishCommittedMCP(ctx context.Context, capability native.SecretCapability, account, credential string) (state.MCPRotation, error) {
	if !a.allows(capability) {
		return state.MCPRotation{}, vaultfence.ErrDenied
	}
	receipt, err := a.store.Credentials().CommittedMCPRotation(ctx, account, credential)
	if err != nil {
		return state.MCPRotation{}, err
	}
	grant := vaultfence.Grant{
		Operation: vaultfence.Operation{ID: receipt.OperationID, Kind: vaultfence.Rotation, Subject: "mcp:" + receipt.CredentialID, Generation: receipt.Generation},
		Epoch:     receipt.MembershipEpoch,
	}
	return receipt, a.client.Finish(ctx, grant)
}

// ReaderRoster reports the complete local enrollment only for a matching attached authority.
func (a *VaultAuthority) ReaderRoster(capability native.SecretCapability) string {
	if !a.allows(capability) {
		return ""
	}
	ids, err := enrolledVaultNodes(a.library, a.client.Actor())
	if err != nil {
		return ""
	}
	return vaultRosterFingerprint(ids)
}

func enrolledVaultNodes(library *registry.Store, node string) ([]string, error) {
	peers, err := library.ListPeers()
	if err != nil {
		return nil, err
	}
	ids := []string{node}
	for _, peer := range peers {
		if peer.Node != node {
			ids = append(ids, peer.Node)
		}
	}
	slices.Sort(ids)
	return ids, nil
}

func vaultRosterFingerprint(sorted []string) string {
	encoded, _ := json.Marshal(sorted)
	sum := sha256.Sum256(encoded)
	return hex.EncodeToString(sum[:])
}

func (a *VaultAuthority) ExchangeMCPLogin(ctx context.Context, capability native.SecretCapability, loginID string, exchange func() error, publish func(state.MCPLoginReceipt) error) error {
	if !a.allows(capability) || publish == nil {
		return vaultfence.ErrDenied
	}
	return a.client.ExchangeOAuthCode(ctx, loginID, exchange, func(receipt vaultfence.OAuthExchangeReceipt) error {
		return publish(state.MCPLoginReceipt{LoginID: loginID, Actor: receipt.Actor, Operation: receipt.Operation, Epoch: receipt.Epoch})
	})
}

func (a *VaultAuthority) RecoverMCPLogin(ctx context.Context, capability native.SecretCapability, account, loginID string, verify func(state.MCPCredential) error) (string, error) {
	if !a.allows(capability) || verify == nil {
		return "", vaultfence.ErrDenied
	}
	var credentialID string
	err := a.client.RecoverOAuthExchange(ctx, loginID, func() (vaultfence.OAuthExchangeReceipt, error) {
		row, receipt, err := a.store.Credentials().CommittedMCPLogin(ctx, account, loginID)
		if err != nil {
			return vaultfence.OAuthExchangeReceipt{}, err
		}
		if err := verify(row); err != nil {
			return vaultfence.OAuthExchangeReceipt{}, err
		}
		credentialID = row.ID
		return vaultfence.OAuthExchangeReceipt{Actor: receipt.Actor, Operation: receipt.Operation, Epoch: receipt.Epoch}, nil
	})
	return credentialID, err
}
