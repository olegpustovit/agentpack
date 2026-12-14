package mesh

import (
	"context"
	"crypto/sha256"
	"crypto/tls"
	"crypto/x509"
	"encoding/hex"
	"encoding/json"
	"errors"
	"io"
	"net"
	"net/http"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"time"

	"github.com/olegpustovit/agentpack/internal/native"
	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/registry"
	"github.com/olegpustovit/agentpack/internal/state"
	"github.com/olegpustovit/agentpack/internal/vaultfence"
)

type vaultTLSFiles struct {
	Certificate string
	Key         string
	CA          string
}

type vaultProvision struct {
	AuthorityID string
	Endpoint    string
	Pin         string
	Member      vaultTLSFiles
	Server      *struct {
		Listen    string
		StateHome string
		TLS       vaultTLSFiles
	}
}

func readVaultProvision(path string) (vaultProvision, error) {
	var provision vaultProvision
	if !filepath.IsAbs(path) {
		return provision, errors.New("vault provisioning file requires an absolute path")
	}
	f, err := os.Open(path)
	if err != nil {
		return provision, errors.New("cannot open vault provisioning file")
	}
	defer f.Close()
	info, err := f.Stat()
	if err != nil || !info.Mode().IsRegular() || info.Size() > 16384 {
		return provision, errors.New("invalid vault provisioning file")
	}
	d := json.NewDecoder(io.LimitReader(f, 16385))
	d.DisallowUnknownFields()
	if d.Decode(&provision) != nil || d.Decode(new(any)) != io.EOF {
		return provision, errors.New("invalid vault provisioning file")
	}
	return provision, nil
}

func (f vaultTLSFiles) load() (tls.Certificate, *x509.CertPool, error) {
	if !filepath.IsAbs(f.Certificate) || !filepath.IsAbs(f.Key) || !filepath.IsAbs(f.CA) {
		return tls.Certificate{}, nil, errors.New("vault TLS files require absolute paths")
	}
	cert, err := tls.LoadX509KeyPair(f.Certificate, f.Key)
	if err != nil {
		return tls.Certificate{}, nil, errors.New("cannot load vault TLS identity")
	}
	ca, err := os.ReadFile(f.CA)
	roots := x509.NewCertPool()
	if err != nil || !roots.AppendCertsFromPEM(ca) {
		return tls.Certificate{}, nil, errors.New("cannot load vault TLS CA")
	}
	return cert, roots, nil
}

// StartVaultProvision opts this gateway into the pinned authority before starting any gateway routes.
// An optional listener reopens an independently initialized authority database.
func StartVaultProvision(ctx context.Context, home, path, node string, library *registry.Store) (func() error, error) {
	if library == nil {
		return nil, vaultfence.ErrUnavailable
	}
	p, err := readVaultProvision(path)
	if err != nil {
		return nil, err
	}
	var pin [32]byte
	if len(p.Pin) != hex.EncodedLen(len(pin)) {
		return nil, errors.New("invalid vault authority pin")
	}
	if _, err := hex.Decode(pin[:], []byte(p.Pin)); err != nil {
		return nil, errors.New("invalid vault authority pin")
	}
	member, roots, err := p.Member.load()
	if err != nil {
		return nil, err
	}
	if member.Leaf == nil || member.Leaf.Subject.CommonName != node {
		return nil, vaultfence.ErrDenied
	}
	key, err := native.LoadMeshSecretKey(home)
	if err != nil {
		return nil, err
	}
	reader := vaultfence.Reader{SecretCapability: native.MeshSecretCapability(key, true), Revision: VaultReaderRevision}
	clear(key[:])
	client, err := vaultfence.NewClient(p.Endpoint, p.AuthorityID, node, reader, &tls.Config{MinVersion: tls.VersionTLS13, Certificates: []tls.Certificate{member}, RootCAs: roots}, pin)
	if err != nil {
		return nil, err
	}
	closeAuthority := func() error { return nil }
	if p.Server != nil {
		closeAuthority, err = startVaultAuthority(ctx, home, p, node, pin, reader, library)
		if err != nil {
			return nil, err
		}
	}
	if err := library.StateStore().Credentials().PrepareMCPRotations(ctx); err != nil {
		return nil, errors.Join(err, closeAuthority())
	}
	if err := library.StateStore().Credentials().PrepareMCPLogins(ctx); err != nil {
		return nil, errors.Join(err, closeAuthority())
	}
	if err := library.StageMeshAuthority(ctx, client); err != nil {
		return nil, errors.Join(err, closeAuthority())
	}
	return closeAuthority, nil
}

func startVaultAuthority(ctx context.Context, home string, p vaultProvision, node string, pin [32]byte, reader vaultfence.Reader, library *registry.Store) (func() error, error) {
	provision := p.Server
	if !filepath.IsAbs(provision.StateHome) || provision.Listen == "" {
		return nil, errors.New("vault authority requires a separate state home and explicit listen address")
	}
	cert, roots, err := provision.TLS.load()
	if err != nil {
		return nil, err
	}
	if cert.Leaf == nil || sha256.Sum256(cert.Leaf.RawSubjectPublicKeyInfo) != pin {
		return nil, vaultfence.ErrDenied
	}
	authorityPath := filepath.Join(provision.StateHome, "state.db")
	authorityFile, err := os.Lstat(authorityPath)
	localFile, localErr := os.Stat(filepath.Join(home, "state.db"))
	if err != nil || localErr != nil || !authorityFile.Mode().IsRegular() || os.SameFile(localFile, authorityFile) {
		return nil, errors.New("vault authority requires a separate initialized state database")
	}
	db, err := state.Open(provision.StateHome)
	if err != nil {
		return nil, err
	}
	authority, err := vaultfence.Open(ctx, db, p.AuthorityID, reader)
	if err != nil {
		return nil, errors.Join(err, db.Close())
	}
	listener, err := net.Listen("tcp", provision.Listen)
	if err != nil {
		return nil, errors.Join(err, db.Close())
	}
	cfg := &tls.Config{MinVersion: tls.VersionTLS13, Certificates: []tls.Certificate{cert}, ClientAuth: tls.RequireAndVerifyClientCert, ClientCAs: roots}
	verify := func(ctx context.Context, roster []string, reader vaultfence.Reader) error {
		return checkVaultRollout(ctx, home, node, hex.EncodeToString(pin[:]), roster, reader.SecretCapability, library, probeVaultProvisionedReaders)
	}
	server := &http.Server{Handler: authority.QualifiedHandler(verify), ReadHeaderTimeout: 5 * time.Second, ReadTimeout: 10 * time.Second, WriteTimeout: 15 * time.Second}
	done := make(chan struct{})
	go func() {
		defer close(done)
		if err := server.Serve(tls.NewListener(listener, cfg)); err != nil && !errors.Is(err, http.ErrServerClosed) {
			_, event := obs.Start(ctx, "mesh", "vault_authority_listen")
			event.Fail(err)
			event.End()
		}
	}()
	return func() error {
		err := server.Close()
		<-done
		return errors.Join(err, db.Close())
	}, nil
}

func checkVaultRollout(ctx context.Context, home, node, pin string, roster []string, capability native.SecretCapability, library *registry.Store, probe func(context.Context, SharingConfig, []string, int, string, string) (map[string]native.SecretCapability, error)) error {
	if !slices.Contains(roster, node) {
		return vaultfence.ErrDenied
	}
	key, err := native.LoadMeshSecretKey(home)
	if err != nil {
		return err
	}
	local := native.MeshSecretCapability(key, true)
	clear(key[:])
	if local != capability {
		return vaultfence.ErrDenied
	}
	client, err := library.VaultAuthority(ctx)
	if err != nil || client == nil {
		return vaultfence.ErrUnavailable
	}
	fingerprint := client.Pin()
	if hex.EncodeToString(fingerprint[:]) != pin || client.Reader() != (vaultfence.Reader{SecretCapability: capability, Revision: VaultReaderRevision}) {
		return vaultfence.ErrDenied
	}
	enrolled, err := enrolledVaultNodes(library, node)
	if err != nil {
		return err
	}
	if !slices.Equal(enrolled, roster) {
		return vaultfence.ErrDenied
	}
	ids := slices.DeleteFunc(slices.Clone(roster), func(id string) bool { return id == node })
	config, err := ReadSharingConfig(library.StateStore())
	if err != nil {
		return err
	}
	verified, err := probe(ctx, config, ids, state.ReplicationVersion, pin, vaultRosterFingerprint(roster))
	if err != nil {
		return err
	}
	return native.CheckSecretWritePreflight(local, ids, verified)
}

// InitializeVaultProvision creates a new authority only on an explicit offline operator command.
func InitializeVaultProvision(ctx context.Context, home, path string, nodes []string) error {
	p, err := readVaultProvision(path)
	if err != nil {
		return err
	}
	if p.Server == nil || !filepath.IsAbs(p.Server.StateHome) || p.AuthorityID == "" || len(nodes) == 0 {
		return errors.New("vault authority initialization requires a separate state home, authority ID and roster")
	}
	key, err := native.LoadMeshSecretKey(home)
	if err != nil {
		return err
	}
	reader := vaultfence.Reader{SecretCapability: native.MeshSecretCapability(key, true), Revision: VaultReaderRevision}
	clear(key[:])
	nodes = slices.Clone(nodes)
	slices.Sort(nodes)
	if len(slices.Compact(nodes)) != len(nodes) {
		return errors.New("duplicate Vault authority roster member")
	}
	members := make([]vaultfence.Member, 0, len(nodes))
	for _, id := range nodes {
		if id == "" || len(id) > 256 || strings.HasPrefix(id, "site:") {
			return vaultfence.ErrDenied
		}
		members = append(members, vaultfence.Member{ID: id, Reader: reader})
	}
	// Creating the directory exclusively avoids silently reinitializing a lost authority database.
	if err := os.Mkdir(p.Server.StateHome, 0700); err != nil {
		return err
	}
	db, err := state.Open(p.Server.StateHome)
	if err != nil {
		return err
	}
	defer db.Close()
	authority, err := vaultfence.Initialize(ctx, db, p.AuthorityID, reader)
	if err != nil {
		return err
	}
	return authority.ReplaceMembers(ctx, 1, members)
}
