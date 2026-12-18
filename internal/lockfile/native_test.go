package lockfile

import (
	"errors"
	"fmt"
	"os"
	"reflect"
	"strings"
	"testing"

	"github.com/olegpustovit/agentpack/internal/mcp"
	"github.com/olegpustovit/agentpack/internal/native"
)

func TestNativeProjectLockParity(t *testing.T) {
	const path = "pack.lock"
	const v2 = ContentHashPrefix + "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
	const v1 = legacyContentHashPrefix + "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
	lock := PackLock{
		Meta:   Meta{Name: "hé\"l\\lo\x00#", Version: "1.2.3"},
		Config: Config{DisabledPlugins: []string{"first", "second#"}},
		Packages: []Package{
			{Kind: PackagePlugin, Module: "a", Direct: true, URL: "https://github.com/acme/demo", Owner: "acme", Repo: "demo", Path: "foo/β", Commit: "a", CacheKey: "b", ContentHash: v2, Name: "demo"},
			{Kind: PackageSkill, Module: "b", ContentHash: v1},
			{Kind: PackageSkill, Module: "c"},
		},
		MCPServers: []mcp.LockedServer{
			{Name: "npm", Source: "local", Launcher: "npm", Status: "pinned", Definition: "digest", Requested: "pkg@1", Package: "pkg", Version: "1.0.0", Integrity: "sha512-test", Registry: "https://example.test/", Host: "example.test", Command: "npx", Bin: "node_modules/pkg/run.js", TreeDigest: "sha256-test", Tree: []mcp.NPMTreeEntry{
				{Path: "node_modules/pkg", Version: "1.0.0", Integrity: "a", Optional: true, OS: []string{"darwin", "!win32"}, CPU: []string{"arm64"}},
				{Path: "node_modules/dep", Version: "0.0.1", Integrity: "b", Resolved: "https://example.test/dep.tgz"},
			}},
			{Name: "other", Launcher: "command", Status: "unpinned", AllowUnpinned: true, Reason: "fixture"},
		},
	}
	canonical, err := lock.Encode()
	if err != nil {
		t.Fatal(err)
	}
	v3, err := (PackLock{Meta: lock.Meta, Packages: lock.Packages}).Encode()
	if err != nil {
		t.Fatal(err)
	}
	if os.Getenv("AGENTPACK_TEST_PM_REQUIRE_CURRENT") == "1" && os.Getenv("AGENTPACK_IMPL_PM") != "go" {
		var snapshot PackLock
		if !native.DecodeLibraryLock(canonical, &snapshot) || snapshot.Packages[1].ContentHash != v1 || snapshot.LegacyContentHashes != 0 {
			t.Fatalf("native Library lock did not retain the legacy hash: %#v", snapshot)
		}
	}
	for _, tc := range []struct {
		name        string
		data        []byte
		writerShape bool
		hashError   bool
	}{
		{name: "v4 npm tree and all fields", data: canonical, writerShape: true},
		{name: "v3 with absent, legacy and current hashes", data: v3, writerShape: true},
		{name: "legacy v2 version key and CRLF", data: []byte("lockfile-version = 2 # Rust v2\r\n[meta]\r\nname = 'legacy'\r\n[config]\r\ndisabled_plugins = ['one', 'two',]\r\n"), writerShape: true},
		{name: "UTF-8 control and empty array", data: []byte("lockfile_version = 2\n[meta]\nname = 'é\u0085'\n[config]\ndisabled_plugins = []\n"), writerShape: true},
		{name: "v2 version aliases", data: []byte("lockfile_version = 0\nlockfile-version = 2"), writerShape: true},
		{name: "inline, quoted and multiline syntax", data: []byte("'lockfile_version' = +2\nmeta = {name = 'project', version = '0.1.0'}\n[config]\ndisabled_plugins = [\n 'one', # comment\n 'two',\n]\n"), writerShape: true},
		{name: "case-folded fields", data: []byte("\"LOCKFILE_VERSION\" = 3\n[META]\nNAME = 'project'\n[[PACKAGES]]\nKIND = 'skill'\nMODULE = 'demo'\n"), writerShape: true},
		{name: "inline package", data: []byte("lockfile_version = 0x02\npackages = [{kind='skill',module='demo'}]\n"), writerShape: true},
		{name: "explicit empty lists", data: []byte("lockfile_version = 3\npackages = []\nmcp_servers = []\n"), writerShape: true},
		{name: "unknown field", data: []byte("lockfile_version = 2\n[[packages]]\nunknown = false\n")},
		{name: "wrong field type", data: []byte("lockfile_version = 2\n[[packages]]\ndirect = 'false'\n")},
		{name: "duplicate", data: []byte("lockfile_version = 2\n[meta]\nname = 'one'\nname = 'two'\n")},
		{name: "bare carriage return", data: []byte("lockfile_version = 2 # comment\rnext\n")},
		{name: "invalid whitespace", data: []byte("\u00a0lockfile_version = 2\n")},
		{name: "version conflict", data: []byte("lockfile_version = 3\nlockfile-version = 2\n")},
		{name: "unsupported version", data: []byte("lockfile_version = 5\n")},
		{name: "kind rejection", data: []byte("lockfile_version = 3\n[[packages]]\nkind = 'other'\n")},
		{name: "present empty hash", data: []byte("lockfile_version = 3\n[[packages]]\ncontent_hash = ''\n"), hashError: true},
		{name: "wrong algorithm", data: []byte("lockfile_version = 3\n[[packages]]\ncontent_hash = 'sha256-tree-v3:abc'\n"), hashError: true},
	} {
		t.Run(tc.name, func(t *testing.T) {
			want, wantErr := parseGo(tc.data, path, true)
			if tc.hashError && !errors.Is(wantErr, ErrContentHash) {
				t.Fatalf("fixture did not produce ErrContentHash: %v", wantErr)
			}
			var decoded PackLock
			handled := native.DecodeProjectLock(tc.data, &decoded)
			switch os.Getenv("AGENTPACK_TEST_PM_PROJECT_LOCK") {
			case "native":
				if handled != tc.writerShape {
					t.Fatalf("capability dispatch = %t, want %t; baseline %v\n%s", handled, tc.writerShape, wantErr, tc.data)
				}
			case "fallback":
				if handled {
					t.Fatal("legacy library unexpectedly decoded project lock")
				}
			}
			if handled && (wantErr != nil || !reflect.DeepEqual(decoded, want)) {
				t.Fatalf("decoded = %#v; want %#v, %v", decoded, want, wantErr)
			}
			got, gotErr := ParseProject("", tc.data)
			genericSyntax := gotErr != nil && wantErr != nil && strings.HasPrefix(gotErr.Error(), "parse lockfile: invalid TOML")
			if !genericSyntax && fmt.Sprint(gotErr) != fmt.Sprint(wantErr) || !reflect.DeepEqual(got, want) {
				t.Fatalf("ParseProject = %#v, %v; want %#v, %v", got, gotErr, want, wantErr)
			}
			t.Setenv("AGENTPACK_IMPL_PM", "go")
			forced, forceErr := ParseProject("", tc.data)
			if !genericSyntax && fmt.Sprint(forceErr) != fmt.Sprint(gotErr) || !reflect.DeepEqual(forced, got) {
				t.Fatalf("forced Go = %#v, %v; want %#v, %v", forced, forceErr, got, gotErr)
			}
		})
	}
}

func FuzzNativeProjectLockParity(f *testing.F) {
	for _, seed := range []string{
		"lockfile_version = 2\n[meta]\nname = 'project'\nversion = '0.0.1'\n",
		"lockfile_version = 3\n[config]\ndisabled_plugins = ['a', '#tag']\n[[packages]]\nkind = 'plugin'\nmodule = 'demo'\n",
		"lockfile_version = 4\n[[mcp_servers]]\nname = 'mcp'\n[[mcp_servers.tree]]\nos = ['linux']\npath = 'pkg'\n",
	} {
		f.Add([]byte(seed))
	}
	f.Fuzz(func(t *testing.T, data []byte) {
		var got PackLock
		if !native.DecodeProjectLock(data, &got) {
			return
		}
		want, err := parseGo(data, "pack.lock", true)
		if err != nil || !reflect.DeepEqual(got, want) {
			t.Fatalf("decoded = %#v; want %#v, %v\ninput %q", got, want, err, data)
		}
	})
}

func BenchmarkParseProjectLock(b *testing.B) {
	for _, count := range []int{1, 128} {
		b.Run(fmt.Sprint(count), func(b *testing.B) {
			lock := PackLock{Meta: Meta{Name: "bench", Version: "1.0.0"}, Packages: make([]Package, count)}
			for i := range lock.Packages {
				lock.Packages[i] = Package{Module: fmt.Sprintf("github.com/acme/demo/%d", i), Kind: PackageSkill, Owner: "acme", Repo: "demo", Path: "skills/demo", Commit: strings.Repeat("a", 40), CacheKey: strings.Repeat("b", 64), ContentHash: ContentHashPrefix + strings.Repeat("c", 64)}
			}
			data, err := lock.Encode()
			if err != nil {
				b.Fatal(err)
			}
			b.ReportAllocs()
			for b.Loop() {
				if _, err := ParseProject("", data); err != nil {
					b.Fatal(err)
				}
			}
		})
	}
}
