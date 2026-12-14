package gateway

import (
	"context"
	"encoding/json"
	"errors"
	"math"

	"github.com/olegpustovit/agentpack/internal/gateway/mesh"
	"github.com/olegpustovit/agentpack/internal/native"
	"github.com/olegpustovit/agentpack/internal/registry"
	"github.com/olegpustovit/agentpack/internal/vaultfence"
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

func (v vaultCodec) open(record native.SecretRecord, cell vaultEnvelope, dst any) error {
	if cell.Format != vaultSealFormat || cell.Revision == 0 {
		return errors.New("invalid sealed credential format or revision")
	}
	record.Revision = cell.Revision
	data, err := v.codec.Open(record, v.key, cell.Payload)
	if err != nil {
		return err
	}
	defer clear(data)
	if json.Unmarshal(data, dst) != nil {
		return errors.New("invalid sealed credential payload")
	}
	return nil
}

func (v vaultCodec) seal(record native.SecretRecord, previous uint64, payload any) (vaultEnvelope, error) {
	if previous == math.MaxUint64 {
		return vaultEnvelope{}, errors.New("sealed credential revision exhausted")
	}
	data, err := json.Marshal(payload)
	if err != nil {
		return vaultEnvelope{}, err
	}
	defer clear(data)
	record.Revision = previous + 1
	body, err := v.codec.Seal(record, v.key, data)
	return vaultEnvelope{Format: vaultSealFormat, Revision: record.Revision, Payload: body}, err
}

func (g *Gateway) withVaultReader(read func(vaultCodec) error) error {
	key, err := native.LoadMeshSecretKey(g.options.Home)
	if err != nil {
		return err
	}
	defer clear(key[:])
	return read(vaultCodec{codec: native.InstalledSecretCodec(), key: key})
}

func (g *Gateway) vaultAuthority(ctx context.Context) (*vaultfence.Client, error) {
	staged, err := registry.StagedVaultAuthority(ctx, g.store)
	if err != nil || !staged {
		return nil, err
	}
	if g.options.Library.Store == nil {
		return nil, vaultfence.ErrUnavailable
	}
	client, err := g.options.Library.Store.VaultAuthority(ctx)
	if err == nil && client == nil {
		return nil, vaultfence.ErrUnavailable
	}
	return client, err
}

// These provider entry points have no staged recovery protocol yet.
func (g *Gateway) requireUnstagedVaultProvider(ctx context.Context) error {
	staged, err := registry.StagedVaultAuthority(ctx, g.store)
	if err == nil && staged {
		return vaultfence.ErrDenied
	}
	return err
}

func checkAuthorityReader(client *vaultfence.Client, codec vaultCodec) error {
	if client.Reader() != (vaultfence.Reader{SecretCapability: native.MeshSecretCapability(codec.key, true), Revision: mesh.VaultReaderRevision}) {
		return vaultfence.ErrDenied
	}
	return nil
}

// withVaultWriter keeps the sealed writer inactive until a distributed fence
// is installed. No production startup path installs one.
func (g *Gateway) withVaultWriter(ctx context.Context, write func(*vaultCodec) error) error {
	client, err := g.vaultAuthority(ctx)
	if err != nil {
		return err
	}
	if client != nil {
		return g.withVaultReader(func(codec vaultCodec) error {
			if err := checkAuthorityReader(client, codec); err != nil {
				return err
			}
			return client.Run(ctx, vaultfence.NewOperation(vaultfence.Write, "vault", 0), func() error { return write(&codec) })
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
