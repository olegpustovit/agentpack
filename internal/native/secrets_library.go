//go:build (linux || darwin || windows) && (amd64 || arm64)

package native

import (
	"encoding/binary"
	"errors"
	"fmt"
	"math"
	"os"
	"runtime"
	"slices"
	"sync"
	"unicode/utf8"
	"unsafe"

	"github.com/ebitengine/purego"
	"golang.org/x/crypto/chacha20poly1305"
)

var processSecretCodec = sync.OnceValue(func() SecretCodec {
	var codec SecretCodec
	FindInstalledLibrary("secrets", 1, func(path string) bool {
		loaded, err := loadSecretCodec(path)
		if err != nil {
			return false
		}
		codec = loaded
		return true
	})
	return codec
})

// InstalledSecretCodec loads the optional native codec once, with a Go rollback.
func InstalledSecretCodec() SecretCodec {
	if os.Getenv("AGENTPACK_IMPL_SECRETS") == "go" {
		return SecretCodec{}
	}
	return processSecretCodec()
}

// LoadSecretCodec verifies the pinned library with the release manifest.
// Load once per process; the native library retains thread-local scratch.
func LoadSecretCodec(manifest, path, version string) (SecretCodec, error) {
	if err := verifyLibraryManifest(manifest, path, "secrets", version, 1); err != nil {
		return SecretCodec{}, err
	}
	return loadSecretCodec(path)
}

func loadSecretCodec(path string) (SecretCodec, error) {
	lookup, unload, err := openLibrary(path)
	if err != nil {
		return SecretCodec{}, err
	}
	var abi func(*abiInfo) int32
	var open func(*uintptr) int32
	var call func(uintptr, uint32, *apBuf, uintptr, *apBuf, uintptr) int32
	var free func(apBuf)
	for _, symbol := range []struct {
		name string
		bind any
	}{
		{"abi", &abi}, {"open", &open}, {"call", &call}, {"free", &free},
	} {
		addr, err := lookup("libap_secrets_" + symbol.name)
		if err != nil {
			unload()
			return SecretCodec{}, err
		}
		purego.RegisterFunc(symbol.bind, addr)
	}
	var info abiInfo
	info.size = uint32(unsafe.Sizeof(info))
	if abi(&info) != 0 || info.major != 1 || info.size != uint32(unsafe.Sizeof(info)) || info.caps&1 == 0 {
		unload()
		return SecretCodec{}, errors.New("incompatible libap_secrets ABI")
	}
	var handle uintptr
	if status := open(&handle); status != 0 || handle == 0 {
		unload()
		return SecretCodec{}, fmt.Errorf("open libap_secrets: status %d", status)
	}
	codec := SecretCodec{callRecord: func(op uint32, payload, key, nonce, aad []byte, use func([]byte) error) error {
		inputs := [4][]byte{payload, key, aad}
		count := 3
		overhead := chacha20poly1305.NonceSizeX + chacha20poly1305.Overhead
		expected := len(payload) - overhead
		if op == secretPut {
			inputs[2], inputs[3] = nonce, aad
			count = 4
			expected = len(payload) + overhead
		}
		var buffers [4]apBuf
		for i, input := range inputs {
			buffers[i] = apBuf{ptr: unsafe.SliceData(input), len: uintptr(len(input))}
		}
		// Keep the borrowed output alive until use returns, then wipe it on this thread.
		runtime.LockOSThread()
		defer runtime.UnlockOSThread()
		var out apBuf
		status := call(handle, op, &buffers[0], uintptr(count), &out, 1)
		runtime.KeepAlive(inputs)
		if out.ptr != nil {
			defer free(out)
		}
		if status != 0 || out.len != uintptr(expected) || (out.ptr == nil) != (out.len == 0) {
			return errors.New("libap_secrets record operation failed")
		}
		return use(unsafe.Slice(out.ptr, out.len))
	}}
	if info.caps&2 != 0 {
		codec.keychainModified = func(input []byte) ([]byte, bool) {
			buffer := apBuf{ptr: unsafe.SliceData(input), len: uintptr(len(input))}
			runtime.LockOSThread()
			defer runtime.UnlockOSThread()
			var out apBuf
			status := call(handle, secretKeychainModified, &buffer, 1, &out, 1)
			runtime.KeepAlive(input)
			if out.ptr != nil {
				defer free(out)
			}
			if status != 0 || (out.ptr == nil) != (out.len == 0) || (out.len != 0 && out.len != 14) {
				return nil, false
			}
			return append([]byte(nil), unsafe.Slice(out.ptr, out.len)...), true
		}
	}

	joinText := func(op uint32, left, right string, want int, failure string) (string, error) {
		if len(right) >= math.MaxInt-want {
			return "", errors.New(failure)
		}
		buffers := [2]apBuf{
			{ptr: unsafe.StringData(left), len: uintptr(len(left))},
			{ptr: unsafe.StringData(right), len: uintptr(len(right))},
		}
		runtime.LockOSThread()
		defer runtime.UnlockOSThread()
		var out apBuf
		status := call(handle, op, &buffers[0], uintptr(len(buffers)), &out, 1)
		runtime.KeepAlive(left)
		runtime.KeepAlive(right)
		if out.ptr != nil {
			defer free(out)
		}
		if status != 0 || out.ptr == nil || out.len != uintptr(want+1+len(right)) {
			return "", errors.New(failure)
		}
		return string(unsafe.Slice(out.ptr, out.len)), nil
	}
	if info.caps&4 != 0 {
		codec.oauthAuthorization = func(kind, access string) (string, error) {
			want := len(kind)
			if want == 0 {
				want = len("Bearer")
			}
			return joinText(secretOAuthAuthorization, kind, access, want, "libap_secrets OAuth authorization operation failed")
		}
	}
	if info.caps&16 != 0 {
		codec.mcpEnvironment = func(name, value string) (string, error) {
			return joinText(secretMCPEnvironment, name, value, len(name), "libap_secrets MCP environment operation failed")
		}
	}
	if info.caps&32 != 0 {
		codec.mcpHeaders = func(headers MCPBridgeHeaders) ([]byte, error) {
			const failure = "libap_secrets MCP header operation failed"
			if len(headers.values) > (math.MaxInt-2)/6 {
				return nil, errors.New(failure)
			}
			buffers := make([]apBuf, 0, 2*len(headers.values))
			maxOutput := 2 + 6*len(headers.values)
			for _, name := range slices.Sorted(headers.Names()) {
				for _, input := range [...]string{name, headers.values[name]} {
					// Stored JSON decodes to UTF-8. Go owns replacement for other inputs.
					if !utf8.ValidString(input) {
						return headers.MarshalJSON()
					}
					if len(input) > (math.MaxInt-maxOutput)/6 {
						return nil, errors.New(failure)
					}
					maxOutput += 6 * len(input)
					buffers = append(buffers, apBuf{ptr: unsafe.StringData(input), len: uintptr(len(input))})
				}
			}
			runtime.LockOSThread()
			defer runtime.UnlockOSThread()
			var out apBuf
			status := call(handle, secretMCPHeaders, unsafe.SliceData(buffers), uintptr(len(buffers)), &out, 1)
			runtime.KeepAlive(buffers)
			if out.ptr != nil {
				defer free(out)
			}
			if status != 0 || out.ptr == nil || out.len < 2 || out.len > uintptr(maxOutput) {
				return nil, errors.New(failure)
			}
			return append([]byte(nil), unsafe.Slice(out.ptr, out.len)...), nil
		}
	}
	if info.caps&8 != 0 {
		codec.githubRedaction = func(value, token string) (string, error) {
			buffers := [2]apBuf{
				{ptr: unsafe.StringData(value), len: uintptr(len(value))},
				{ptr: unsafe.StringData(token), len: uintptr(len(token))},
			}
			runtime.LockOSThread()
			defer runtime.UnlockOSThread()
			var out apBuf
			status := call(handle, secretGitHubRedaction, &buffers[0], uintptr(len(buffers)), &out, 1)
			runtime.KeepAlive(value)
			runtime.KeepAlive(token)
			if out.ptr != nil {
				defer free(out)
			}
			// A one-byte token gives the largest possible expansion. The Basic
			// credential is longer than the replacement and can only shorten it.
			if status != 0 || (out.ptr == nil) != (out.len == 0) || out.len > math.MaxInt ||
				out.len > 0 && (out.len-1)/uintptr(len("[redacted]")) >= uintptr(len(value)) {
				return "", errors.New("libap_secrets GitHub redaction operation failed")
			}
			return string(unsafe.Slice(out.ptr, out.len)), nil
		}
	}
	if info.caps&64 != 0 {
		codec.mcpVaultScreen = func(data []byte, sent [][]byte) (bool, error) {
			buffers := make([]apBuf, 1, 1+len(sent))
			buffers[0] = apBuf{ptr: unsafe.SliceData(data), len: uintptr(len(data))}
			for _, value := range sent {
				buffers = append(buffers, apBuf{ptr: unsafe.SliceData(value), len: uintptr(len(value))})
			}
			runtime.LockOSThread()
			defer runtime.UnlockOSThread()
			var out apBuf
			status := call(handle, secretMCPVaultScreen, &buffers[0], uintptr(len(buffers)), &out, 1)
			runtime.KeepAlive(buffers)
			if out.ptr != nil {
				defer free(out)
			}
			if status != 0 || out.ptr == nil || out.len != 1 || *out.ptr > 1 {
				return false, errors.New("libap_secrets MCP Vault screening operation failed")
			}
			return *out.ptr == 1, nil
		}
	}
	if info.caps&128 != 0 {
		codec.agentSignInDecode = func(encoded []byte) ([]byte, error) {
			const failure = "libap_secrets agent sign-in decode failed"
			if len(encoded)%4 != 0 {
				return nil, errors.New(failure)
			}
			expected := len(encoded) / 4 * 3
			if len(encoded) != 0 && encoded[len(encoded)-1] == '=' {
				expected--
				if encoded[len(encoded)-2] == '=' {
					expected--
				}
			}
			buffer := apBuf{ptr: unsafe.SliceData(encoded), len: uintptr(len(encoded))}
			runtime.LockOSThread()
			defer runtime.UnlockOSThread()
			var out apBuf
			status := call(handle, secretAgentSignInDecode, &buffer, 1, &out, 1)
			runtime.KeepAlive(encoded)
			if out.ptr != nil {
				defer free(out)
			}
			if status != 0 || out.len != uintptr(expected) || (out.ptr == nil) != (out.len == 0) {
				return nil, errors.New(failure)
			}
			data := make([]byte, expected)
			copy(data, unsafe.Slice(out.ptr, out.len))
			return data, nil
		}
	}
	if info.caps&(1<<8) != 0 {
		codec.gitDelivery = func(payload, key, aad []byte, generation int64) (GitIdentityDelivery, bool, error) {
			const compatibility = 3
			var expected [8]byte
			binary.LittleEndian.PutUint64(expected[:], uint64(generation))
			inputs := [...][]byte{payload, key, aad, expected[:]}
			var buffers [len(inputs)]apBuf
			for i, input := range inputs {
				buffers[i] = apBuf{ptr: unsafe.SliceData(input), len: uintptr(len(input))}
			}
			runtime.LockOSThread()
			defer runtime.UnlockOSThread()
			var out apBuf
			status := call(handle, secretGitDelivery, &buffers[0], uintptr(len(buffers)), &out, 1)
			runtime.KeepAlive(inputs)
			if out.ptr != nil {
				defer free(out)
			}
			if status == compatibility && out.ptr == nil && out.len == 0 {
				return GitIdentityDelivery{}, false, nil
			}
			if status != 0 || out.ptr == nil || out.len < 16 || out.len > 2*64*1024 {
				return GitIdentityDelivery{}, false, errors.New("libap_secrets Git identity delivery failed")
			}
			delivery, err := decodeGitDeliveryProjection(unsafe.Slice(out.ptr, out.len))
			return delivery, true, err
		}
	}
	return codec, nil
}

func decodeGitDeliveryProjection(body []byte) (GitIdentityDelivery, error) {
	const failure = "invalid libap_secrets Git identity projection"
	next := func() (string, bool) {
		if len(body) < 4 {
			return "", false
		}
		size := binary.LittleEndian.Uint32(body[:4])
		body = body[4:]
		if uint64(size) > uint64(len(body)) || !utf8.Valid(body[:size]) {
			return "", false
		}
		value := string(body[:size])
		body = body[size:]
		return value, true
	}
	var fields [4]string
	for i := range fields {
		value, ok := next()
		if !ok {
			return GitIdentityDelivery{}, errors.New(failure)
		}
		fields[i] = value
	}
	delivery := GitIdentityDelivery{
		sshKey: NewSSHPrivateKey(fields[0]), sshPub: fields[1],
		Token: NewGitHubToken(fields[2]), Login: fields[3],
	}
	for len(body) != 0 {
		alias, ok := next()
		if !ok {
			return GitIdentityDelivery{}, errors.New(failure)
		}
		delivery.Aliases = append(delivery.Aliases, alias)
	}
	return delivery, nil
}
