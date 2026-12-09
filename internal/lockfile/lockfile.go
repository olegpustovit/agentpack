package lockfile

import (
	"bytes"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"sort"
	"strings"

	"github.com/olegpustovit/agentpack/internal/paths"
	"github.com/pelletier/go-toml/v2"
)

// Version is the newest lockfile schema. Version 3 adds package content_hash
// values and [[mcp_servers]] to version 2; version 4 adds the locked npm
// dependency tree of an MCP server (tree, tree_digest, bin). A lock is written
// at the oldest version that holds what it records, so binaries that predate
// a version keep reading locks that do not need it.
const (
	Version     uint32 = 4
	version3    uint32 = 3
	baseVersion uint32 = 2
)

// ContentHashPrefix names the tree digest algorithm stored in content_hash.
const ContentHashPrefix = "sha256-tree-v2:"

// legacyContentHashPrefix digested trees extracted without execute bits. In a
// project lock it counts as no content hash until `agentpack lock` records v2.
const legacyContentHashPrefix = "sha256-tree-v1:"

// ErrContentHash marks a lock whose content_hash key is present but is not a
// digest this build can check. Such a lock is never regenerated automatically.
var ErrContentHash = errors.New("invalid content hash in lockfile")

// ContentHashError is the ErrContentHash for one package.
type ContentHashError struct{ Module, Value, Path string }

func (err *ContentHashError) Unwrap() error { return ErrContentHash }

func (err *ContentHashError) Error() string {
	return fmt.Sprintf("%v: package %s has content_hash %q in %s, but a content hash must be %s followed by 64 lowercase hex digits; nothing was fetched or staged; restore pack.lock from version control, or upgrade agentpack if a newer version wrote it", ErrContentHash, err.Module, err.Value, err.Path, ContentHashPrefix)
}

func (err *ContentHashError) Details() string {
	return strings.Join([]string{
		"invalid content_hash in pack.lock: " + err.Module,
		"  found     " + fmt.Sprintf("%q", err.Value),
		"  expected  " + ContentHashPrefix + "<64 lowercase hex digits>",
		"  lockfile  " + err.Path,
		"  fix       restore pack.lock from version control, or upgrade agentpack if a newer version wrote it",
	}, "\n") + "\n"
}

func (err *ContentHashError) Summary() string {
	return fmt.Sprintf("invalid content_hash for %s in pack.lock: nothing was fetched or staged", err.Module)
}

// ValidContentHash reports whether value is a complete tree digest of a known
// algorithm. Library records and older mesh peers still carry sha256-tree-v1;
// a lock is held to the current one by parse.
func ValidContentHash(value string) bool {
	digest, found := strings.CutPrefix(value, ContentHashPrefix)
	if !found {
		digest, found = strings.CutPrefix(value, legacyContentHashPrefix)
	}
	if !found || len(digest) != 64 {
		return false
	}
	for _, character := range digest {
		if !(character >= '0' && character <= '9' || character >= 'a' && character <= 'f') {
			return false
		}
	}
	return true
}

// contentHashKeys reports, per [[packages]] entry in file order, whether the
// content_hash key is written at all, so an empty value is not read as absent.
func contentHashKeys(data []byte) ([]bool, error) {
	var raw struct {
		Packages []map[string]any `toml:"packages"`
	}
	if err := toml.Unmarshal(data, &raw); err != nil {
		return nil, fmt.Errorf("parse lockfile: %w", err)
	}
	present := make([]bool, len(raw.Packages))
	for index, pkg := range raw.Packages {
		_, present[index] = pkg["content_hash"]
	}
	return present, nil
}

type PackageKind string

const (
	PackageSkill  PackageKind = "skill"
	PackagePlugin PackageKind = "plugin"
)

func (kind *PackageKind) UnmarshalText(text []byte) error {
	value := PackageKind(text)
	if value != PackageSkill && value != PackagePlugin {
		return fmt.Errorf("unknown package kind %q", text)
	}
	*kind = value
	return nil
}

type Meta struct {
	Name    string `toml:"name"`
	Version string `toml:"version"`
}

type Config struct {
	DisabledPlugins []string `toml:"disabled_plugins,omitempty"`
}

type Package struct {
	Module   string      `toml:"module"`
	Direct   bool        `toml:"direct,omitempty"`
	Kind     PackageKind `toml:"kind"`
	URL      string      `toml:"url"`
	Owner    string      `toml:"owner"`
	Repo     string      `toml:"repo"`
	Path     string      `toml:"path,omitempty"`
	Commit   string      `toml:"commit"`
	CacheKey string      `toml:"cache_key"`
	// ContentHash is the tree digest of the cached package. Empty means the
	// lock predates content hashes and the package is not verified.
	ContentHash string `toml:"content_hash,omitempty"`
	Name        string `toml:"name,omitempty"`
}

const (
	MCPPinned     = "pinned"
	MCPUnpinnable = "unpinnable"
	MCPUnpinned   = "unpinned"
)

// MCPServer records what one merged MCP server definition runs. Environment
// values and arguments are never stored; Definition is a digest of them.
type MCPServer struct {
	Name          string `toml:"name"`
	Source        string `toml:"source"`
	Launcher      string `toml:"launcher"`
	Status        string `toml:"status"`
	Definition    string `toml:"definition"`
	Requested     string `toml:"requested,omitempty"`
	Package       string `toml:"package,omitempty"`
	Version       string `toml:"version,omitempty"`
	Integrity     string `toml:"integrity,omitempty"`
	Registry      string `toml:"registry,omitempty"`
	Host          string `toml:"host,omitempty"`
	Command       string `toml:"command,omitempty"`
	AllowUnpinned bool   `toml:"allow_unpinned,omitempty"`
	Reason        string `toml:"reason,omitempty"`
	// Bin is the package's executable that npx would run, relative to the
	// package directory. TreeDigest and Tree lock every package npm installs
	// for the server, so its dependencies cannot change between launches.
	Bin        string         `toml:"bin,omitempty"`
	TreeDigest string         `toml:"tree_digest,omitempty"`
	Tree       []NPMTreeEntry `toml:"tree,omitempty"`
}

// NPMTreeEntry is one installed package of a locked npm tree: where npm puts
// it (node_modules/...), the exact version and the registry tarball integrity.
// OS and CPU hold npm's platform constraints of optional packages.
type NPMTreeEntry struct {
	Path      string   `toml:"path"`
	Version   string   `toml:"version"`
	Integrity string   `toml:"integrity"`
	Resolved  string   `toml:"resolved,omitempty"`
	Optional  bool     `toml:"optional,omitempty"`
	OS        []string `toml:"os,omitempty"`
	CPU       []string `toml:"cpu,omitempty"`
}

type PackLock struct {
	LockfileVersion uint32      `toml:"lockfile_version"`
	Meta            Meta        `toml:"meta"`
	Config          Config      `toml:"config,omitempty"`
	Packages        []Package   `toml:"packages,omitempty"`
	MCPServers      []MCPServer `toml:"mcp_servers,omitempty"`
	// LegacyContentHashes counts sha256-tree-v1 hashes Load treated as absent.
	LegacyContentHashes int `toml:"-"`
}

// diskLock uses a pointer so the empty config table is omitted exactly as it
// is by the canonical writer. PackLock keeps the friendlier concrete value in code.
type diskLock struct {
	LockfileVersion       uint32      `toml:"lockfile_version"`
	LegacyLockfileVersion uint32      `toml:"lockfile-version,omitempty"`
	Meta                  Meta        `toml:"meta"`
	Config                *Config     `toml:"config,omitempty"`
	Packages              []Package   `toml:"packages,omitempty"`
	MCPServers            []MCPServer `toml:"mcp_servers,omitempty"`
}

func EmptyForProject(projectRoot string) PackLock {
	name := filepath.Base(projectRoot)
	if name == "." || name == string(filepath.Separator) || name == "" {
		name = "project"
	}
	return PackLock{LockfileVersion: baseVersion, Meta: Meta{Name: name, Version: "0.0.1"}}
}

func Load(projectRoot string) (PackLock, error) {
	return LoadFromPath(paths.LockPath(projectRoot))
}

// ParseProject parses bytes read from (or written to) projectRoot's pack.lock,
// exactly as Load would, for a caller that also digests those bytes.
func ParseProject(projectRoot string, data []byte) (PackLock, error) {
	return parse(data, paths.LockPath(projectRoot), true)
}

// LoadFromPath reads a lock. Save replaces it in one rename, so a reader sees
// a whole file; writers are serialized by the project's mutation lock.
func LoadFromPath(path string) (PackLock, error) {
	data, err := ReadBytes(path)
	if err != nil {
		return PackLock{}, err
	}
	return parse(data, path, true)
}

// ReadBytes reads a lockfile for callers that also need to digest or copy its exact bytes.
func ReadBytes(path string) ([]byte, error) {
	data, err := readLockFile(path)
	if err != nil {
		return nil, fmt.Errorf("read lockfile %s: %w", path, err)
	}
	return data, nil
}

// Parse validates an in-memory lockfile, such as a Library snapshot. Those
// keep the sha256-tree-v1 hashes they were recorded with; only a project's
// pack.lock treats them as absent.
func Parse(data []byte) (PackLock, error) {
	return parse(data, paths.LockPath(""), false)
}

func parse(data []byte, path string, dropLegacy bool) (PackLock, error) {
	var disk diskLock
	decoder := toml.NewDecoder(bytes.NewReader(data)).DisallowUnknownFields()
	if err := decoder.Decode(&disk); err != nil {
		var unknown *toml.StrictMissingError
		if errors.As(err, &unknown) {
			fields := make([]string, 0, len(unknown.Errors))
			for _, item := range unknown.Errors {
				fields = append(fields, strings.Join(item.Key(), "."))
			}
			return PackLock{}, fmt.Errorf("parse lockfile: unsupported field(s) %s in %s; run `agentpack lock` to regenerate it", strings.Join(fields, ", "), path)
		}
		return PackLock{}, fmt.Errorf("parse lockfile: %w", err)
	}
	if disk.LockfileVersion == 0 {
		disk.LockfileVersion = disk.LegacyLockfileVersion
	} else if disk.LegacyLockfileVersion != 0 && disk.LegacyLockfileVersion != disk.LockfileVersion {
		return PackLock{}, fmt.Errorf("parse lockfile: conflicting lockfile_version values in %s", path)
	}
	if disk.LockfileVersion != baseVersion && disk.LockfileVersion != version3 && disk.LockfileVersion != Version {
		return PackLock{}, fmt.Errorf("parse lockfile: unsupported lockfile_version %d (expected %d to %d); run `agentpack lock` to regenerate %s", disk.LockfileVersion, baseVersion, Version, path)
	}
	present, err := contentHashKeys(data)
	if err != nil {
		return PackLock{}, err
	}
	legacy := 0
	for index, pkg := range disk.Packages {
		// go-toml assigns string kinds directly and does not call UnmarshalText, so validate here.
		if pkg.Kind != "" {
			if err := new(PackageKind).UnmarshalText([]byte(pkg.Kind)); err != nil {
				return PackLock{}, fmt.Errorf("parse lockfile: %w", err)
			}
		}
		// "No content hash" means the key is absent. A key that is present must
		// hold a well-formed digest of a known algorithm, or the lock is refused.
		if !present[index] {
			continue
		}
		if !ValidContentHash(pkg.ContentHash) {
			return PackLock{}, &ContentHashError{Module: pkg.Module, Value: pkg.ContentHash, Path: path}
		}
		// A v1 hash cannot verify a tree that keeps execute bits, so it stages
		// like an absent one; `agentpack lock` records v2 under the same pins.
		if dropLegacy && strings.HasPrefix(pkg.ContentHash, legacyContentHashPrefix) {
			disk.Packages[index].ContentHash = ""
			legacy++
		}
	}
	lock := PackLock{LockfileVersion: disk.LockfileVersion, Meta: disk.Meta, Packages: disk.Packages, MCPServers: disk.MCPServers, LegacyContentHashes: legacy}
	if disk.Config != nil {
		lock.Config = *disk.Config
	}
	return lock, nil
}

func (lock PackLock) Plugins() []Package { return lock.packagesByKind(PackagePlugin) }
func (lock PackLock) Skills() []Package  { return lock.packagesByKind(PackageSkill) }
func (lock PackLock) PluginCount() int   { return len(lock.Plugins()) }
func (lock PackLock) SkillCount() int    { return len(lock.Skills()) }

// UnverifiedPackages lists modules whose lock entry has no content hash.
func (lock PackLock) UnverifiedPackages() []string {
	var modules []string
	for _, pkg := range lock.Packages {
		if pkg.CacheKey != "" && pkg.ContentHash == "" {
			modules = append(modules, pkg.Module)
		}
	}
	return modules
}

func (lock PackLock) MCPServer(name string) (MCPServer, bool) {
	for _, server := range lock.MCPServers {
		if server.Name == name {
			return server, true
		}
	}
	return MCPServer{}, false
}

func (lock PackLock) usesVersion3() bool {
	if len(lock.MCPServers) != 0 {
		return true
	}
	for _, pkg := range lock.Packages {
		if pkg.ContentHash != "" {
			return true
		}
	}
	return false
}

func (lock PackLock) packagesByKind(kind PackageKind) []Package {
	result := make([]Package, 0, len(lock.Packages))
	for _, pkg := range lock.Packages {
		if pkg.Kind == kind {
			result = append(result, pkg)
		}
	}
	return result
}

func (lock PackLock) Save(projectRoot string) error {
	_, err := lock.SaveBytes(projectRoot)
	return err
}

// SaveBytes is Save that also returns the bytes it wrote.
func (lock PackLock) SaveBytes(projectRoot string) ([]byte, error) {
	data, err := lock.Encode()
	if err != nil {
		return nil, err
	}
	path := paths.LockPath(projectRoot)
	if err := writeLockFile(path, data); err != nil {
		return nil, fmt.Errorf("write lockfile %s: %w", path, err)
	}
	return data, nil
}

// Encode returns the canonical TOML lockfile without writing it.
func (lock PackLock) Encode() ([]byte, error) {
	snapshot := lock
	snapshot.Packages = append([]Package(nil), lock.Packages...)
	sort.Slice(snapshot.Packages, func(i, j int) bool {
		return snapshot.Packages[i].Module < snapshot.Packages[j].Module
	})
	snapshot.MCPServers = append([]MCPServer(nil), lock.MCPServers...)
	sort.Slice(snapshot.MCPServers, func(i, j int) bool {
		return snapshot.MCPServers[i].Name < snapshot.MCPServers[j].Name
	})
	snapshot.LockfileVersion = baseVersion
	if snapshot.usesVersion3() {
		snapshot.LockfileVersion = version3
	}
	for _, server := range snapshot.MCPServers {
		if len(server.Tree) != 0 {
			snapshot.LockfileVersion = Version
		}
	}
	disk := diskLock{LockfileVersion: snapshot.LockfileVersion, Meta: snapshot.Meta, Packages: snapshot.Packages, MCPServers: snapshot.MCPServers}
	if len(snapshot.Config.DisabledPlugins) != 0 {
		config := snapshot.Config
		disk.Config = &config
	}
	var output bytes.Buffer
	if err := toml.NewEncoder(&output).Encode(disk); err != nil {
		return nil, fmt.Errorf("encode lockfile: %w", err)
	}
	return output.Bytes(), nil
}

func Init(projectRoot, name, version string) error {
	path := paths.LockPath(projectRoot)
	if _, err := os.Stat(path); err == nil {
		return fmt.Errorf("pack.lock already exists: %s", path)
	} else if !errors.Is(err, os.ErrNotExist) {
		return fmt.Errorf("inspect lockfile %s: %w", path, err)
	}
	lock := EmptyForProject(projectRoot)
	if name != "" {
		lock.Meta.Name = name
	}
	if version != "" {
		lock.Meta.Version = version
	}
	if _, err := paths.EnsureUserAgentpackLayout(); err != nil {
		return err
	}
	return lock.Save(projectRoot)
}
