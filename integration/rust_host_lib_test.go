package integration

import (
	"bufio"
	"bytes"
	"compress/gzip"
	"crypto/ecdsa"
	"crypto/elliptic"
	"crypto/rand"
	"crypto/sha256"
	"crypto/tls"
	"crypto/x509"
	"encoding/json"
	"encoding/pem"
	"fmt"
	"io"
	"math/big"
	"net/http"
	"net/http/httptest"
	"net/url"
	"os"
	"os/exec"
	"path/filepath"
	"reflect"
	"runtime"
	"strings"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/cli"
	"github.com/olegpustovit/agentpack/internal/native"
	"golang.org/x/net/http/httpproxy"
)

func TestRustLibraryUpgradeGoParity(t *testing.T) {
	host := rustHost(t)
	pm := os.Getenv("AGENTPACK_RUST_PM")
	db := os.Getenv("AGENTPACK_RUST_DB")
	if pm == "" || db == "" {
		t.Skip("set AGENTPACK_RUST_PM and AGENTPACK_RUST_DB to the real libraries")
	}
	const version = "1.2.3"
	scratch := t.TempDir()
	goHome, rustHome := filepath.Join(scratch, "go"), filepath.Join(scratch, "rust")
	binary := filepath.Join(scratch, filepath.Base(host))
	copyParityFile(t, host, binary, 0700)
	target := runtime.GOOS + "/" + runtime.GOARCH
	assets := make(map[string][]byte)
	libraryPaths := make(map[string]string)
	publishFixture := func(name, release string, library []byte, digest [32]byte, manifestVersion string) {
		t.Helper()
		component := name
		if agent, ok := strings.CutPrefix(name, "harness_"); ok {
			component = "harness%2F" + agent
		}
		base := "/olegpustovit/agentpack/releases/download/lib%2F" + component + "%2Fv" + release + "/"
		ext := filepath.Ext(pm)
		asset := "libap_" + name + "-" + strings.ReplaceAll(target, "/", "_") + ext
		assets[base+asset] = library
		assets[base+"release-manifest.json"] = []byte(fmt.Sprintf(
			`{"abi_major":1,"libraries":[{"name":%q,"version":%q,"sha256":{%q:"%x"}}]}`,
			name, manifestVersion, target, digest))
		libraryPaths[name] = filepath.Join("agentpack-libs", name, release, fmt.Sprintf("%x", digest), "libap_"+name+ext)
	}
	pmBytes, err := os.ReadFile(pm)
	if err != nil {
		t.Fatal(err)
	}
	dbBytes, err := os.ReadFile(db)
	if err != nil {
		t.Fatal(err)
	}
	publishFixture("pm", "1.3.0", pmBytes, sha256.Sum256(pmBytes), "1.3.0")
	publishFixture("db", "1.3.0", dbBytes, sha256.Sum256(dbBytes), "1.3.0")
	publishFixture("pm", version, pmBytes, sha256.Sum256(pmBytes), version)
	publishFixture("db", version, dbBytes, sha256.Sum256(dbBytes), version)
	bad := []byte("not a dynamic library")
	// Prepare separate release paths so concurrent test requests only read the fixture map.
	publishFixture("db", "1.2.4", bad, sha256.Sum256(dbBytes), "1.2.4")
	publishFixture("db", "1.2.5", bad, sha256.Sum256(bad), "1.2.5")
	publishFixture("db", "1.2.6", dbBytes, sha256.Sum256(dbBytes), "1.2.7")
	oversized := make([]byte, (32<<20)+1)
	publishFixture("db", "1.2.10", oversized, sha256.Sum256(oversized), "1.2.10")
	publishFixture("db", "1.2.11", dbBytes, sha256.Sum256(dbBytes), "1.2.11")
	publishFixture("db", version, dbBytes, sha256.Sum256(dbBytes), version)
	assets["/olegpustovit/agentpack/releases/download/lib%2Fdb%2Fv1.2.9/release-manifest.json"] = make([]byte, (64<<10)+1)
	agy := os.Getenv("AGENTPACK_RUST_AGY")
	if agy != "" {
		data, err := os.ReadFile(agy)
		if err != nil {
			t.Fatal(err)
		}
		publishFixture("harness_agy", version, data, sha256.Sum256(data), version)
	}
	proxy, bypass, roots, caFile := rustReleaseProxy(t, assets)
	selectProxy := (&httpproxy.Config{HTTPSProxy: proxy.String(), NoProxy: bypass}).ProxyFunc()
	transport := &http.Transport{Proxy: func(r *http.Request) (*url.URL, error) {
		return selectProxy(r.URL)
	}, TLSClientConfig: &tls.Config{RootCAs: roots}}
	previous := http.DefaultTransport
	http.DefaultTransport = transport
	t.Cleanup(func() {
		http.DefaultTransport = previous
		transport.CloseIdleConnections()
	})
	t.Setenv("AGENTPACK_HOME", goHome)
	t.Setenv("SSL_CERT_FILE", caFile)
	for _, key := range []string{"HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy", "ALL_PROXY", "all_proxy"} {
		t.Setenv(key, proxy.String())
	}
	t.Setenv("NO_PROXY", bypass)
	t.Setenv("no_proxy", "*") // Uppercase, when nonempty, takes precedence.
	runRust := func(args ...string) *exec.Cmd {
		command := exec.CommandContext(t.Context(), binary, args...)
		command.Env = append(os.Environ(), "AGENTPACK_HOME="+rustHome)
		return command
	}
	var observations []goParityCommand
	compare := func(name, version, failure string) {
		t.Helper()
		var goOut bytes.Buffer
		runner := cli.Runner{Stdin: strings.NewReader(""), Stdout: &goOut, Stderr: io.Discard}
		code, goErr := runner.Execute(t.Context(), []string{"lib", "upgrade", name, version})
		observation := goParityCommand{Args: []string{"lib", "upgrade", name, version}, ExitCode: code, Stdout: goOut.String()}
		if failure != "" {
			observation.StderrContains = []string{failure}
		}
		observations = append(observations, observation)
		command := runRust("lib", "upgrade", name, version)
		var rustErr bytes.Buffer
		command.Stderr = &rustErr
		out, err := command.Output()
		if failure == "" {
			if err != nil || goErr != nil || code != 0 || !bytes.Equal(out, goOut.Bytes()) {
				t.Fatalf("Go %q (exit %d, %v), Rust %q (%v, %s)", goOut.Bytes(), code, goErr, out, err, rustErr.String())
			}
		} else if err == nil || goErr == nil || code != command.ProcessState.ExitCode() || len(out) != 0 || goOut.Len() != 0 || !strings.Contains(goErr.Error(), failure) || !strings.Contains(rustErr.String(), failure) {
			t.Fatalf("want %q: Go exit=%d %v; Rust exit=%d %q %v", failure, code, goErr, command.ProcessState.ExitCode(), rustErr.String(), err)
		}
	}
	compare("db", version, "")
	compare("pm", version, "")
	compare("db", version, "")
	if agy != "" {
		compare("harness_agy", version, "")
	}
	for name, path := range libraryPaths {
		goAsset, err := os.ReadFile(filepath.Join(goHome, path))
		if err != nil {
			t.Fatal(err)
		}
		if got, err := os.ReadFile(filepath.Join(rustHome, path)); err != nil || !bytes.Equal(got, goAsset) {
			t.Fatalf("%s installed payload differs: %v", name, err)
		}
	}
	goLock := readLibraryParityLock(t, goHome)
	before := readLibraryParityLock(t, rustHome)
	if !reflect.DeepEqual(goLock, before) {
		t.Fatalf("Go lock: %+v; Rust lock: %+v", goLock, before)
	}
	for _, tc := range []struct{ version, failure string }{
		{"1.2.4", "SHA-256 mismatch"}, {"1.2.5", "ABI"}, {"1.2.6", "manifest pins"},
		{"1.2.8", "404"}, {"1.2.9", "exceeds 65536 bytes"}, {"1.2.10", "exceeds 33554432 bytes"}, {"../bad", "invalid db release version"},
	} {
		compare("db", tc.version, tc.failure)
		if after := readLibraryParityLock(t, rustHome); !reflect.DeepEqual(before, after) {
			t.Fatalf("failed %s upgrade changed the active lock", tc.version)
		}
	}
	if out, err := runRust("lib", "upgrade", "db", "1.2.11").CombinedOutput(); err == nil || !bytes.Contains(out, []byte("URL contains credentials")) || bytes.Contains(out, []byte("fixture-password")) {
		t.Fatalf("Rust accepted redirect credentials or exposed them: %q, %v", out, err)
	}
	if after := readLibraryParityLock(t, rustHome); !reflect.DeepEqual(before, after) {
		t.Fatal("credential-bearing redirect changed the active lock")
	}
	// Race one Go and one Rust activation against the same guard and lock.
	t.Setenv("AGENTPACK_HOME", rustHome)
	rust := runRust("lib", "upgrade", "pm", "1.3.0")
	var output bytes.Buffer
	rust.Stdout, rust.Stderr = &output, &output
	if err := rust.Start(); err != nil {
		t.Fatal(err)
	}
	goErr := native.UpgradeLibrary(t.Context(), "db", "1.3.0")
	rustErr := rust.Wait()
	if goErr != nil || rustErr != nil {
		t.Fatalf("concurrent activation failed: Go %v, Rust %v (%s)", goErr, rustErr, output.String())
	}
	committed, err := json.Marshal(readLibraryParityLock(t, rustHome))
	if err != nil || bytes.Count(committed, []byte("1.3.0")) != 2 {
		t.Fatalf("concurrent activation lost a pin: %s (%v)", committed, err)
	}
	if out, err := runRust("verify-upgrade", rustHome).CombinedOutput(); err != nil || !bytes.Contains(out, []byte("libap_pm")) || !bytes.Contains(out, []byte("libap_db")) {
		t.Fatalf("Rust could not verify its activated pins: %q, %v", out, err)
	}
	recordGoParity(t, "commands.json", observations)
}

func readLibraryParityLock(t *testing.T, home string) map[string]any {
	t.Helper()
	data, err := os.ReadFile(filepath.Join(home, "libs.lock"))
	if err != nil {
		t.Fatal(err)
	}
	var lock map[string]any
	if err := json.Unmarshal(data, &lock); err != nil {
		t.Fatal(err)
	}
	return lock
}

// Both production clients fetch their normal release URL through this local TLS proxy.
func rustProxyCertificate(t *testing.T, domains ...string) (tls.Certificate, *x509.CertPool, string) {
	t.Helper()
	newKey := func() *ecdsa.PrivateKey {
		key, err := ecdsa.GenerateKey(elliptic.P256(), rand.Reader)
		if err != nil {
			t.Fatal(err)
		}
		return key
	}
	create := func(template, parent *x509.Certificate, public, signer *ecdsa.PrivateKey) []byte {
		der, err := x509.CreateCertificate(rand.Reader, template, parent, &public.PublicKey, signer)
		if err != nil {
			t.Fatal(err)
		}
		return der
	}
	now := time.Now()
	caKey, serverKey := newKey(), newKey()
	ca := &x509.Certificate{SerialNumber: big.NewInt(1), NotBefore: now.Add(-time.Hour), NotAfter: now.Add(time.Hour), BasicConstraintsValid: true, IsCA: true, KeyUsage: x509.KeyUsageCertSign}
	caDER := create(ca, ca, caKey, caKey)
	issuer, err := x509.ParseCertificate(caDER)
	if err != nil {
		t.Fatal(err)
	}
	leaf := &x509.Certificate{SerialNumber: big.NewInt(2), NotBefore: ca.NotBefore, NotAfter: ca.NotAfter, DNSNames: append([]string{"github.com", "localhost"}, domains...), KeyUsage: x509.KeyUsageDigitalSignature, ExtKeyUsage: []x509.ExtKeyUsage{x509.ExtKeyUsageServerAuth}}
	certificate := tls.Certificate{Certificate: [][]byte{create(leaf, issuer, serverKey, caKey)}, PrivateKey: serverKey}
	roots := x509.NewCertPool()
	roots.AddCert(issuer)
	caFile := filepath.Join(t.TempDir(), "release-ca.pem")
	if err := os.WriteFile(caFile, pem.EncodeToMemory(&pem.Block{Type: "CERTIFICATE", Bytes: caDER}), 0600); err != nil {
		t.Fatal(err)
	}
	return certificate, roots, caFile
}

func rustReleaseProxy(t *testing.T, assets map[string][]byte) (*url.URL, string, *x509.CertPool, string) {
	t.Helper()
	certificate, roots, caFile := rustProxyCertificate(t)
	direct := httptest.NewUnstartedServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Header.Get("Authorization") != "" || r.Header.Get("Proxy-Authorization") != "" {
			t.Error("redirected asset received proxy or account credentials")
			http.Error(w, "unexpected credentials", http.StatusBadRequest)
			return
		}
		body, ok := assets[r.URL.EscapedPath()]
		if !ok {
			http.NotFound(w, r)
			return
		}
		if !strings.Contains(r.Header.Get("Accept-Encoding"), "gzip") {
			t.Error("release client did not request gzip")
		}
		w.Header().Set("Content-Encoding", "gzip")
		compressed := gzip.NewWriter(w)
		_, _ = compressed.Write(body)
		_ = compressed.Close()
	}))
	direct.TLS = &tls.Config{Certificates: []tls.Certificate{certificate}}
	direct.StartTLS()
	t.Cleanup(direct.Close)
	directURL, err := url.Parse(direct.URL)
	if err != nil {
		t.Fatal(err)
	}
	bypass := "localhost.:" + directURL.Port()
	directURL.Host = bypass
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Method != http.MethodConnect || r.Host != "github.com:443" ||
			!strings.EqualFold(r.Header.Get("Proxy-Authorization"), "Basic cGFyaXR5OnNjcmF0Y2g=") {
			http.Error(w, "unexpected proxy request", http.StatusBadRequest)
			return
		}
		connection, buffered, err := http.NewResponseController(w).Hijack()
		if err != nil {
			t.Error(err)
			return
		}
		defer connection.Close()
		_ = connection.SetDeadline(time.Now().Add(10 * time.Second))
		_, _ = buffered.WriteString("HTTP/1.1 200 Connection Established\r\n\r\n")
		if err := buffered.Flush(); err != nil {
			t.Error(err)
			return
		}
		secure := tls.Server(connection, &tls.Config{Certificates: []tls.Certificate{certificate}})
		request, err := http.ReadRequest(bufio.NewReader(secure))
		if err != nil {
			t.Errorf("release proxy read: %v", err)
			return
		}
		defer request.Body.Close()
		path := request.URL.EscapedPath()
		location := ""
		body, ok := assets[path]
		status := http.StatusOK
		if !ok {
			status = http.StatusNotFound
		} else if !strings.HasSuffix(path, "release-manifest.json") {
			redirect := *directURL
			if strings.Contains(path, "%2Fv1.2.11/") {
				redirect.User = url.UserPassword("fixture-user", "fixture-password")
			}
			location = redirect.String() + path
			status, body = http.StatusFound, nil
		}
		response := &http.Response{StatusCode: status, ProtoMajor: 1, ProtoMinor: 1, Header: make(http.Header), Body: io.NopCloser(bytes.NewReader(body)), ContentLength: int64(len(body)), Close: true}
		if location != "" {
			response.Header.Set("Location", location)
		}
		if err := response.Write(secure); err != nil {
			t.Errorf("release proxy write: %v", err)
		}
	}))
	t.Cleanup(server.Close)
	proxy, err := url.Parse(server.URL)
	if err != nil {
		t.Fatal(err)
	}
	proxy.User = url.UserPassword("parity", "scratch")
	return proxy, bypass, roots, caFile
}
