//go:build codemode_aot && (((linux || darwin) && (amd64 || arm64)) || (windows && amd64))

package mcp

import (
	"crypto/sha256"
	"flag"
	"fmt"
	"os"
	"path/filepath"
	"runtime"
	"testing"

	"github.com/olegpustovit/agentpack/third_party/qjs"
)

var codeAOTLibrary = flag.String("code-test-aot-library", "", "pin a trusted Code Mode qualification library")

func init() {
	setup = func() func() {
		path := *codeAOTLibrary
		if path == "" {
			return func() {}
		}
		if !filepath.IsAbs(path) {
			panic("-code-test-aot-library requires an absolute path")
		}
		home, err := os.MkdirTemp("", "codemode-pin-")
		if err != nil {
			panic(err)
		}
		if err := pinGuest(home, path); err != nil {
			panic(err)
		}
		return func() { _ = os.RemoveAll(home) }
	}
}

func pinGuest(home, path string) error {
	data, err := os.ReadFile(path)
	if err != nil {
		return err
	}
	digest := fmt.Sprintf("%x", sha256.Sum256(data))
	dir := filepath.Join(home, "agentpack-libs", "codemode", "0.1.0", digest)
	if err := os.MkdirAll(dir, 0700); err != nil {
		return err
	}
	if err := os.WriteFile(filepath.Join(dir, "libap_codemode"+filepath.Ext(path)), data, 0700); err != nil {
		return err
	}
	pin := fmt.Sprintf(`{"pins":{"codemode":{"abi_major":1,"libraries":[{"name":"codemode","version":"0.1.0","sha256":{"%s/%s":"%s"}}]}}}`, runtime.GOOS, runtime.GOARCH, digest)
	if err := os.WriteFile(filepath.Join(home, "libs.lock"), []byte(pin), 0600); err != nil {
		return err
	}
	return os.Setenv("AGENTPACK_HOME", home)
}

func TestAOTLibraryABI(t *testing.T) {
	if *codeAOTLibrary == "" {
		t.Skip("requires the Code Mode qualification library")
	}
	m, _ := testCodeServer(t)
	if m.codeMode.runtimeOptions(t.Context()).InstantiateGuest == nil {
		t.Fatal("verified Code Mode guest ABI was not selected")
	}
	t.Setenv("AGENTPACK_CODEMODE", "off")
	if m.codeMode.runtimeOptions(t.Context()).InstantiateGuest != nil {
		t.Fatal("forced wazero still selected native")
	}
}

func TestAOTGuestReentrantExport(t *testing.T) {
	if *codeAOTLibrary == "" {
		t.Skip("requires the Code Mode qualification library")
	}
	m, _ := testCodeServer(t)
	rt, err := qjs.New(m.codeMode.runtimeOptions(t.Context()))
	if err != nil {
		t.Fatal(err)
	}
	defer rt.Close()
	vm := rt.Context()
	vm.SetFunc("inner", func(*qjs.This) (*qjs.Value, error) {
		return vm.Eval("inner", qjs.Code("40 + 2"))
	})
	vm.SetFunc("outer", func(*qjs.This) (*qjs.Value, error) {
		return vm.Eval("outer", qjs.Code("inner()"))
	})
	for range 2 {
		result, err := vm.Eval("cell", qjs.Code("outer()"))
		if err != nil {
			t.Fatal(err)
		}
		answer := result.Int32()
		result.Free()
		if answer != 42 {
			t.Fatalf("nested result = %d, want 42", answer)
		}
	}
	memory := rt.Mem()
	rt.Close()
	if size := memory.Size(); size != 0 {
		t.Fatalf("closed guest still reports %d memory bytes", size)
	}
}
