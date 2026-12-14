package mesh

import (
	"context"
	"encoding/hex"
	"errors"

	"github.com/olegpustovit/agentpack/internal/native"
	"github.com/olegpustovit/agentpack/internal/registry"
	"github.com/olegpustovit/agentpack/internal/state"
	"github.com/olegpustovit/agentpack/internal/vaultfence"
)

// VaultAuthority couples the pinned mesh client with the local credential journal.
type VaultAuthority struct {
	client *vaultfence.Client
	store  *state.Store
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
	return &VaultAuthority{client: client, store: store}, nil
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
	if err := c.DispatchMCPRotation(ctx, reservation); err != nil {
		return err
	}
	if err := a.client.Start(ctx, grant); err != nil {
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
