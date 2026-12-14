package qjs

import (
	"context"
	"crypto/sha256"
	"fmt"
	"testing"
)

func TestEmbeddedImagesAndCellReentry(t *testing.T) {
	SetMaxMemoryPages(1024)
	for _, tc := range []struct {
		name string
		ng   bool
		wasm []byte
		pin  string
	}{
		{"shipping", false, wasmBytes, "faa5f7d4f565e816fa6056484aa80c07c133e7a3cceb4ecce777d7b12842db3f"},
		{"quickjs-ng", true, wasmNGBytes, "e2dd9b41060f47705e4a65dfb3600135f67ea30d54d5b0e7a6fd29426fc704ae"},
	} {
		t.Run(tc.name, func(t *testing.T) {
			if digest := fmt.Sprintf("%x", sha256.Sum256(tc.wasm)); digest != tc.pin {
				t.Fatalf("embedded image digest = %s, want %s", digest, tc.pin)
			}
			rt, err := New(Option{Context: context.Background(), CloseOnContextDone: true, NoHostFS: true,
				NoHostModules: true, MemoryLimit: 64 << 20, QuickJSNG: tc.ng, CacheExportedFunctions: true})
			if err != nil {
				t.Fatal(err)
			}
			defer rt.Close()
			vm := rt.Context()
			vm.SetFunc("nested", func(*This) (*Value, error) { return vm.Eval("nested", Code("40 + 2")) })
			for range 2 {
				value, err := vm.Eval("outer", Code("nested()"))
				if err != nil {
					t.Fatal(err)
				}
				result := value.Int32()
				value.Free()
				if result != 42 {
					t.Fatalf("nested result = %d", result)
				}
			}
		})
	}
}
