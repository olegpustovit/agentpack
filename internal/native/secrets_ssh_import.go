package native

import (
	"errors"
	"io"
	"io/fs"
	"os"
	"path/filepath"
	"strings"

	"golang.org/x/crypto/ssh"
)

const gitIdentityKeyLimit = 64 << 10

type GitIdentitySSHKeyInfo struct {
	Path        string `json:"path"`
	Fingerprint string `json:"fingerprint"`
	State       string `json:"state"`
	OnGitHub    *bool  `json:"on_github,omitempty"`
}

func ScanMachineGitIdentityKeys(home string) ([]GitIdentitySSHKeyInfo, error) {
	keys := []GitIdentitySSHKeyInfo{}
	root, err := openIdentitySSHDirectory(home)
	if errors.Is(err, os.ErrNotExist) {
		return keys, nil
	}
	if err != nil {
		return nil, err
	}
	defer root.Close()
	files, err := fs.ReadDir(root.FS(), ".")
	if err != nil {
		return nil, err
	}
	for _, file := range files {
		name, ok := strings.CutSuffix(file.Name(), ".pub")
		if !ok || !validIdentityKeyName(name) {
			continue
		}
		key, _ := inspectIdentitySSHKey(root, name)
		keys = append(keys, key)
	}
	return keys, nil
}

func openIdentitySSHDirectory(home string) (*os.Root, error) {
	root, err := os.OpenRoot(home)
	if err != nil {
		return nil, err
	}
	defer root.Close()
	info, err := root.Lstat(".ssh")
	if err != nil {
		return nil, err
	}
	if !info.IsDir() {
		return nil, os.ErrNotExist
	}
	sshDir, err := root.OpenRoot(".ssh")
	if err != nil {
		return nil, err
	}
	opened, err := sshDir.Stat(".")
	if err != nil || !os.SameFile(info, opened) {
		sshDir.Close()
		return nil, errors.New("the SSH directory changed while opening it")
	}
	return sshDir, nil
}

func validIdentityKeyName(name string) bool {
	return name != "." && filepath.IsLocal(name) && filepath.Base(name) == name && !strings.ContainsAny(name, "/\\\x00")
}

// readIdentitySSHFile accepts regular files only and opens them relative to the verified SSH directory.
func readIdentitySSHFile(root *os.Root, name string) ([]byte, error) {
	before, err := root.Lstat(name)
	if err != nil || !before.Mode().IsRegular() || before.Size() > gitIdentityKeyLimit {
		return nil, errors.New("unreadable SSH key file")
	}
	file, err := root.Open(name)
	if err != nil {
		return nil, errors.New("unreadable SSH key file")
	}
	defer file.Close()
	info, err := file.Stat()
	if err != nil || !os.SameFile(before, info) || !info.Mode().IsRegular() {
		return nil, errors.New("SSH key file changed while opening it")
	}
	body, err := io.ReadAll(io.LimitReader(file, gitIdentityKeyLimit+1))
	if err != nil || len(body) > gitIdentityKeyLimit {
		clear(body)
		return nil, errors.New("could not read SSH key")
	}
	return body, nil
}

// inspectIdentitySSHKey requires a matching public file, so a transfer can only read keys eligible in a scan.
func inspectIdentitySSHKey(root *os.Root, name string) (GitIdentitySSHKeyInfo, SSHPrivateKey) {
	key := GitIdentitySSHKeyInfo{Path: filepath.Join(root.Name(), name), State: "unreadable"}
	public, err := readIdentitySSHFile(root, name+".pub")
	if err != nil {
		return key, SSHPrivateKey{}
	}
	key.Fingerprint = SSHKeyFingerprint(string(public))
	if key.Fingerprint == "" {
		return key, SSHPrivateKey{}
	}
	private, err := readIdentitySSHFile(root, name)
	if err != nil {
		return key, SSHPrivateKey{}
	}
	defer clear(private)
	signer, err := ssh.ParsePrivateKey(private)
	var encrypted *ssh.PassphraseMissingError
	switch {
	case errors.As(err, &encrypted):
		key.State = "passphrase"
	case err == nil && ssh.FingerprintSHA256(signer.PublicKey()) == key.Fingerprint:
		key.State = "importable"
		return key, NewSSHPrivateKey(string(private))
	}
	return key, SSHPrivateKey{}
}

func ReadMachineGitIdentityKey(path string) (SSHPrivateKey, error) {
	home, err := os.UserHomeDir()
	if err != nil {
		return SSHPrivateKey{}, err
	}
	dir := filepath.Join(home, ".ssh")
	name := filepath.Base(path)
	if !filepath.IsAbs(path) || strings.ContainsRune(path, 0) || !validIdentityKeyName(name) || path != filepath.Join(dir, name) {
		return SSHPrivateKey{}, gitIdentitySSHInputError("choose a key from the machine's SSH scan")
	}
	root, err := openIdentitySSHDirectory(home)
	if errors.Is(err, os.ErrNotExist) {
		return SSHPrivateKey{}, gitIdentitySSHInputError("SSH key is no longer available")
	}
	if err != nil {
		return SSHPrivateKey{}, err
	}
	defer root.Close()
	key, private := inspectIdentitySSHKey(root, name)
	if key.State != "importable" {
		return SSHPrivateKey{}, gitIdentitySSHInputError("the selected SSH key is not importable")
	}
	return private, nil
}

func ReadLegacyGitIdentityKey(body io.Reader) (SSHPrivateKey, error) {
	data, err := io.ReadAll(io.LimitReader(body, gitIdentityKeyLimit+1))
	defer clear(data)
	if err != nil || len(data) > gitIdentityKeyLimit {
		return SSHPrivateKey{}, errors.New("could not read the selected machine's SSH key")
	}
	return NewSSHPrivateKey(string(data)), nil
}
