package gateway

import (
	"context"
	"errors"

	"github.com/olegpustovit/agentpack/internal/gateway/mesh"
	"github.com/olegpustovit/agentpack/internal/native"
)

const vaultSealFormat = 1

var errVaultWriteFence = errors.New("sealed credential write requires a mesh write fence")

type vaultStorage struct {
	probeReaders vaultReaderProbe
	writeFence   func(context.Context, native.SecretCapability, func() error) error
}

type vaultEnvelope struct {
	Format   int    `json:"seal_format"`
	Revision uint64 `json:"seal_revision"`
	Payload  []byte `json:"sealed_payload"`
}

type vaultCodec struct {
	codec native.SecretCodec
	key   *[32]byte
}

func (g *Gateway) withVaultReader(read func(vaultCodec) error) error {
	key, err := native.LoadMeshSecretKey(g.options.Home)
	if err != nil {
		return err
	}
	defer clear(key[:])
	return read(vaultCodec{codec: native.InstalledSecretCodec(), key: key})
}

func (g *Gateway) vaultAuthority(ctx context.Context) (*mesh.VaultAuthority, error) {
	return mesh.ResolveVaultAuthority(ctx, g.store, g.options.Library.Store)
}

func (g *Gateway) requireUnstagedVaultProvider(ctx context.Context) error {
	return mesh.RequireLegacyVaultProvider(ctx, g.store)
}

// withVaultWriter uses the authority when startup has attached a provisioned fence.
func (g *Gateway) withVaultWriter(ctx context.Context, write func(*vaultCodec) error) error {
	client, err := g.vaultAuthority(ctx)
	if err != nil {
		return err
	}
	if client != nil {
		return g.withVaultReader(func(codec vaultCodec) error {
			return client.Write(ctx, native.MeshSecretCapability(codec.key, true), func() error { return write(&codec) })
		})
	}
	if g.vault.writeFence == nil {
		return write(nil)
	}
	return g.withVaultReader(func(codec vaultCodec) error {
		return g.vault.writeFence(ctx, native.MeshSecretCapability(codec.key, true), func() error {
			return write(&codec)
		})
	})
}
