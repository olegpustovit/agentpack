//go:build (linux || darwin || windows) && (amd64 || arm64)

package native

import (
	"crypto/sha256"
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"testing"
	"time"
	"unsafe"
)

func TestSecretCodecNativeInterop(t *testing.T) {
	requireOAuthAuthorization := os.Getenv("AGENTPACK_TEST_SECRETS_REQUIRE_OP6") == "1"
	requireGitHubRedaction := os.Getenv("AGENTPACK_TEST_SECRETS_REQUIRE_OP7") == "1"
	requireMCPEnvironment := os.Getenv("AGENTPACK_TEST_SECRETS_REQUIRE_OP8") == "1"
	requireMCPHeaders := os.Getenv("AGENTPACK_TEST_SECRETS_REQUIRE_OP9") == "1"
	requireMCPVaultScreen := os.Getenv("AGENTPACK_TEST_SECRETS_REQUIRE_OP10") == "1"
	requireAgentSignInDecode := os.Getenv("AGENTPACK_TEST_SECRETS_REQUIRE_OP11") == "1"
	requireGitDelivery := os.Getenv("AGENTPACK_TEST_SECRETS_REQUIRE_OP12") == "1"
	requireSealedOAuthDelivery := os.Getenv("AGENTPACK_TEST_SECRETS_REQUIRE_OP13") == "1"
	requireSealedStaticMCPDelivery := os.Getenv("AGENTPACK_TEST_SECRETS_REQUIRE_OP14") == "1"
	requireCredentialScreen := os.Getenv("AGENTPACK_TEST_SECRETS_REQUIRE_OP15") == "1"
	lib := os.Getenv("AGENTPACK_TEST_SECRETS_LIBRARY")
	if lib == "" {
		if requireOAuthAuthorization || requireGitHubRedaction || requireMCPEnvironment || requireMCPHeaders || requireMCPVaultScreen || requireAgentSignInDecode || requireGitDelivery || requireSealedOAuthDelivery || requireSealedStaticMCPDelivery || requireCredentialScreen {
			t.Fatal("strict qualification requires a candidate libap_secrets")
		}
		t.Skip("set AGENTPACK_TEST_SECRETS_LIBRARY to a locally built ap_secrets library")
	}
	manifest := filepath.Join(t.TempDir(), "release-manifest.json")
	const version = "0.1.0"
	if _, err := LoadSecretCodec(manifest, lib, version); err == nil {
		t.Fatal("loaded libap_secrets without a manifest")
	}
	contents, err := os.ReadFile(lib)
	if err != nil {
		t.Fatal(err)
	}
	data, err := json.Marshal(releaseManifest{ABIMajor: 1, Libraries: []releaseLibrary{{
		Name: "secrets", Version: version, SHA256: map[string]string{
			runtime.GOOS + "/" + runtime.GOARCH: fmt.Sprintf("%x", sha256.Sum256(contents)),
		},
	}}})
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(manifest, data, 0600); err != nil {
		t.Fatal(err)
	}
	if _, err := LoadSecretCodec(manifest, lib, "wrong-version"); err == nil {
		t.Fatal("loaded libap_secrets with an unpinned version")
	}
	native, err := LoadSecretCodec(manifest, lib, version)
	if err != nil {
		t.Fatal(err)
	}
	t.Run("keychain metadata interop", func(t *testing.T) {
		t.Logf("native keychain metadata = %t", native.keychainModified != nil)
		checkKeychainMetadata(t, native)
	})
	if err := probeLibrary(lib, "secrets"); err != nil {
		t.Fatalf("upgrade ABI probe: %v", err)
	}
	t.Run("native write Go read", func(t *testing.T) { checkSecretCodec(t, native, SecretCodec{}) })
	t.Run("Go write native read", func(t *testing.T) { checkSecretCodec(t, SecretCodec{}, native) })
	t.Run("native and Go static MCP record wire", func(t *testing.T) {
		checkMCPStaticRecord(t, native, SecretCodec{})
		checkMCPStaticRecord(t, SecretCodec{}, native)
	})
	t.Run("OAuth authorization delivery", func(t *testing.T) {
		t.Logf("native OAuth authorization = %t", native.oauthAuthorization != nil)
		if requireOAuthAuthorization && native.oauthAuthorization == nil {
			t.Fatal("candidate libap_secrets lacks OAuth authorization op 6")
		}
		checkOAuthDelivery(t, native)
		checkSealedOAuthReaderCompatibility(t, native)
	})
	t.Run("sealed OAuth delivery projection", func(t *testing.T) {
		t.Logf("native sealed OAuth delivery = %t", native.oauthDelivery != nil)
		if requireSealedOAuthDelivery && native.oauthDelivery == nil {
			t.Fatal("candidate libap_secrets lacks sealed OAuth delivery op 13")
		}
		checkSealedOAuthProjection(t, native)
	})
	t.Run("sealed static MCP delivery projection", func(t *testing.T) {
		t.Logf("native sealed static MCP delivery = %t", native.staticMCPDelivery != nil)
		if requireSealedStaticMCPDelivery && native.staticMCPDelivery == nil {
			t.Fatal("candidate libap_secrets lacks sealed static MCP delivery op 14")
		}
		checkSealedStaticMCPProjection(t, native)
	})
	t.Run("credential screen parity", func(t *testing.T) {
		if native.credentialScreen == nil {
			if requireCredentialScreen {
				t.Fatal("candidate libap_secrets lacks credential screening op 15")
			}
			t.Skip("candidate lacks optional credential screening")
		}
		checkCredentialScreen(t, native)
	})
	t.Run("GitHub diagnostic redaction", func(t *testing.T) {
		t.Logf("native GitHub redaction = %t", native.githubRedaction != nil)
		if requireGitHubRedaction && native.githubRedaction == nil {
			t.Fatal("candidate libap_secrets lacks GitHub redaction op 7")
		}
		checkGitHubRedaction(t, native)
	})
	t.Run("MCP process environment encoding", func(t *testing.T) {
		t.Logf("native MCP process environment = %t", native.mcpEnvironment != nil)
		if requireMCPEnvironment && native.mcpEnvironment == nil {
			t.Fatal("candidate libap_secrets lacks MCP environment op 8")
		}
		checkMCPProcessEnvironment(t, native)
	})
	t.Run("MCP static header JSON", func(t *testing.T) {
		t.Logf("native MCP header JSON = %t", native.mcpHeaders != nil)
		if requireMCPHeaders && native.mcpHeaders == nil {
			t.Fatal("candidate libap_secrets lacks MCP header op 9")
		}
		checkMCPHeaderJSON(t, native)
	})
	t.Run("MCP Vault output screening", func(t *testing.T) {
		t.Logf("native MCP Vault screening = %t", native.mcpVaultScreen != nil)
		if requireMCPVaultScreen && native.mcpVaultScreen == nil {
			t.Fatal("candidate libap_secrets lacks MCP Vault screening op 10")
		}
		checkMCPVaultScreen(t, native)
	})
	t.Run("agent sign-in base64 decode", func(t *testing.T) {
		t.Logf("native agent sign-in decode = %t", native.agentSignInDecode != nil)
		if requireAgentSignInDecode && native.agentSignInDecode == nil {
			t.Fatal("candidate libap_secrets lacks agent sign-in decode op 11")
		}
		checkAgentSignInDataParity(t, native)
	})
	t.Run("native OAuth revocation", func(t *testing.T) { checkSealedOAuthRevocation(t, native, SecretCodec{}) })
	t.Run("native OAuth refresh and Go delivery", func(t *testing.T) { checkSealedOAuthRefresh(t, native, SecretCodec{}) })
	t.Run("native agent sign-in and Go delivery", func(t *testing.T) { checkAgentSignInDelivery(t, native, SecretCodec{}) })
	t.Run("Go agent sign-in and native delivery", func(t *testing.T) { checkAgentSignInDelivery(t, SecretCodec{}, native) })
	t.Run("native Git identity and Go delivery", func(t *testing.T) { checkGitIdentityDelivery(t, native, SecretCodec{}) })
	t.Run("Go Git identity and native delivery", func(t *testing.T) { checkGitIdentityDelivery(t, SecretCodec{}, native) })
	t.Run("sealed Git delivery projection", func(t *testing.T) {
		t.Logf("native sealed Git delivery = %t", native.gitDelivery != nil)
		if requireGitDelivery && native.gitDelivery == nil {
			t.Fatal("candidate libap_secrets lacks sealed Git delivery op 12")
		}
		checkGitDeliveryProjection(t, native)
	})
	t.Run("native Git identity and Go secret reader", func(t *testing.T) { checkGitIdentitySecretWire(t, native, SecretCodec{}) })
	t.Run("Go Git identity and native secret reader", func(t *testing.T) { checkGitIdentitySecretWire(t, SecretCodec{}, native) })
	t.Run("installed pin and Go rollback", func(t *testing.T) {
		home := filepath.Dir(manifest)
		t.Setenv("AGENTPACK_HOME", home)
		t.Setenv("AGENTPACK_IMPL_SECRETS", "")
		path := upgradedLibraryPath(home, "secrets", version, sha256.Sum256(contents))
		if err := os.MkdirAll(filepath.Dir(path), 0700); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(path, contents, 0700); err != nil {
			t.Fatal(err)
		}
		pin, err := decodeReleaseManifest(data)
		if err != nil {
			t.Fatal(err)
		}
		if err := activateLibrary(t.Context(), home, "secrets", pin); err != nil {
			t.Fatal(err)
		}
		loaded := InstalledSecretCodec()
		if loaded.callRecord == nil {
			t.Fatal("installed native secrets pin did not load")
		}
		t.Setenv("AGENTPACK_IMPL_SECRETS", "go")
		rollback := InstalledSecretCodec()
		if rollback.callRecord != nil || rollback.oauthAuthorization != nil || rollback.githubRedaction != nil || rollback.mcpEnvironment != nil || rollback.mcpHeaders != nil || rollback.mcpVaultScreen != nil || rollback.agentSignInDecode != nil || rollback.gitDelivery != nil || rollback.oauthDelivery != nil || rollback.staticMCPDelivery != nil {
			t.Fatal("forced Go still selected native secrets")
		}
		checkSecretCodec(t, loaded, rollback)
		checkKeychainMetadata(t, loaded)
		checkKeychainMetadata(t, rollback)
		checkOAuthDelivery(t, loaded)
		checkOAuthDelivery(t, rollback)
		checkSealedOAuthReaderCompatibility(t, loaded)
		checkSealedOAuthReaderCompatibility(t, rollback)
		checkSealedOAuthProjection(t, loaded)
		checkSealedOAuthProjection(t, rollback)
		checkSealedStaticMCPProjection(t, loaded)
		checkSealedStaticMCPProjection(t, rollback)
		checkGitDeliveryProjection(t, loaded)
		checkGitDeliveryProjection(t, rollback)
		if (loaded.githubRedaction != nil) != (native.githubRedaction != nil) {
			t.Fatal("installed pin changed GitHub redaction capability")
		}
		checkGitHubRedaction(t, loaded)
		checkGitHubRedaction(t, rollback)
		checkMCPProcessEnvironment(t, loaded)
		checkMCPProcessEnvironment(t, rollback)
		checkMCPHeaderJSON(t, loaded)
		checkMCPHeaderJSON(t, rollback)
		checkMCPVaultScreen(t, loaded)
		checkMCPVaultScreen(t, rollback)
		checkAgentSignInDataParity(t, loaded)
		checkAgentSignInDataParity(t, rollback)
	})
}

func TestSecretsABIValidation(t *testing.T) {
	size := uint32(unsafe.Sizeof(abiInfo{}))
	for _, valid := range []abiInfo{
		{size: size, major: 1, minor: 0, caps: 0x1ff},
		{size: size, major: 1, minor: 1, caps: 0x3ff},
		{size: size, major: 1, minor: 2, caps: 0x7ff},
		{size: size, major: 1, minor: 3, caps: 0xfff},
	} {
		if err := validateSecretsABI(valid); err != nil {
			t.Errorf("valid ABI %+v rejected: %v", valid, err)
		}
	}
	for _, invalid := range []abiInfo{
		{size: size, major: 2, minor: 0, caps: 0x1ff},
		{size: size - 1, major: 1, minor: 0, caps: 0x1ff},
		{size: size, major: 1, minor: 0, caps: 0},
		{size: size, major: 1, minor: 0, caps: 0x3ff},
		{size: size, major: 1, minor: 1, caps: 0x7ff},
		{size: size, major: 1, minor: 2, caps: 0xfff},
	} {
		if err := validateSecretsABI(invalid); err == nil {
			t.Errorf("invalid ABI %+v accepted", invalid)
		}
	}
}

func TestSecretsReleaseGateRequiresCurrentOps(t *testing.T) {
	script, err := os.ReadFile("../../scripts/qualify-release-lib.sh")
	if err != nil {
		t.Fatal(err)
	}
	text := string(script)
	for op := 6; op <= 15; op++ {
		flag := fmt.Sprintf("AGENTPACK_TEST_SECRETS_REQUIRE_OP%d=1", op)
		if !strings.Contains(text, flag) {
			t.Errorf("qualify-release-lib.sh missing %s", flag)
		}
	}
}

func TestGoKeychainMetadata(t *testing.T) {
	checkKeychainMetadata(t, SecretCodec{})
}

func checkKeychainMetadata(t *testing.T, codec SecretCodec) {
	t.Helper()
	correct := time.Date(2026, 12, 8, 1, 8, 14, 0, time.UTC)
	cases := []struct {
		name, attrs string
		want        time.Time
	}{
		{"attributes", `keychain: "/Users/example/Library/Keychains/login.keychain-db"
  "cdat"<timedate>=0x00  "20260101000000Z\000"
  "mdat"<timedate>=0x32303236313230383031303831345A00  "20261208010814Z\000"`, correct},
		{"missing modification timestamp", `"cdat"<timedate>=0xFF  "20260101000000Z"`, time.Time{}},
		{"malformed first attribute", `"mdat"<timedate>=0x01 "bad" "mdat"<timedate>=0xFF "20261208010814Z"`, correct},
		{"invalid calendar date", `"mdat"<timedate>=0xAB "20260231010814Z"`, time.Time{}},
		{"missing whitespace", `"mdat"<timedate>=0xAB"20261208010814Z"`, time.Time{}},
		{"lowercase hex", `"mdat"<timedate>=0xAb "20261208010814Z"`, time.Time{}},
	}
	for _, tc := range cases {
		got, ok := codec.KeychainModified([]byte(tc.attrs))
		if !got.Equal(tc.want) || ok == tc.want.IsZero() {
			t.Errorf("%s: timestamp=%v valid=%t", tc.name, got, ok)
		}
	}
}
