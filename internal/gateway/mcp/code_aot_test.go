//go:build codemode_aot && (((linux || darwin) && (amd64 || arm64)) || (windows && amd64))

package mcp

import (
	"context"
	"encoding/binary"
	"errors"
	"flag"
	"fmt"
	"os"
	"path/filepath"
	"sync"
	"sync/atomic"
	"testing"
	"unsafe"

	"github.com/ebitengine/purego"
	"github.com/olegpustovit/agentpack/third_party/qjs"
)

// A production gateway has no path to this test loader. Its file must be a
// trusted local qualification build. Keep it loaded for the life of the tests.
var codeAOTLibrary = flag.String("code-test-aot-library", "", "use a trusted Code Mode qualification library")

func TestMain(m *testing.M) {
	flag.Parse()
	if path := *codeAOTLibrary; path != "" {
		load := sync.OnceValues(func() (*aotGuestLibrary, error) { return loadAOTQualificationLibrary(path) })
		qualifyCodeGuest = func(option qjs.Option) (*qjs.Guest, error) {
			library, err := load()
			if err != nil {
				return nil, err
			}
			return library.instantiate(option)
		}
	}
	os.Exit(m.Run())
}

type aotGuestLibrary struct {
	callback uintptr
	open     func(uint64, uintptr, *uintptr, *uintptr) int32
	close    func(uintptr, uintptr)
	cancel   func(uintptr)
	call     func(uintptr, uintptr, *byte, uintptr, *uint64, uintptr, *uint64) int32
	memory   func(uintptr, uintptr, uint32, uint32, *byte, uint32) int64
}

func loadAOTQualificationLibrary(path string) (*aotGuestLibrary, error) {
	if !filepath.IsAbs(path) {
		return nil, errors.New("-code-test-aot-library requires an absolute path")
	}
	lookup, closeLibrary, err := openAOTLibrary(path)
	if err != nil {
		return nil, fmt.Errorf("load Code Mode qualification library: %w", err)
	}
	var library aotGuestLibrary
	for _, symbol := range []struct {
		name string
		slot any
	}{
		{"open", &library.open}, {"close", &library.close}, {"cancel", &library.cancel},
		{"call", &library.call}, {"memory", &library.memory},
	} {
		addr, err := lookup("libap_codemode_guest_" + symbol.name)
		if err != nil {
			closeLibrary()
			return nil, fmt.Errorf("bind Code Mode qualification %s: %w", symbol.name, err)
		}
		purego.RegisterFunc(symbol.slot, addr)
	}
	library.callback = purego.NewCallback(aotProxy)
	return &library, nil
}

type aotGuest struct {
	library *aotGuestLibrary
	cell    uintptr
	scope   uintptr
	option  qjs.Option
}

var aotOwnerID atomic.Uint64
var aotOwners sync.Map

func (l *aotGuestLibrary) instantiate(option qjs.Option) (*qjs.Guest, error) {
	if !option.NoHostFS || !option.NoHostModules || !option.CloseOnContextDone ||
		option.StartFunctionName != "" || len(option.QuickJSWasmBytes) != 0 || option.MemoryLimit != codeMemoryLimit {
		return nil, errors.New("unsupported qualification guest options")
	}
	id := aotOwnerID.Add(1)
	guest := &aotGuest{library: l, option: option}
	var cancel uintptr
	if l.open(id, l.callback, &guest.cell, &cancel) != 0 {
		return nil, errors.New("open qualification guest")
	}
	aotOwners.Store(id, guest)
	cancelled := make(chan struct{})
	stopCancel := context.AfterFunc(option.Context, func() {
		l.cancel(cancel)
		close(cancelled)
	})
	return &qjs.Guest{
		Memory:   guest,
		Lookup:   func(name string) qjs.GuestFunction { return aotFunction{guest: guest, name: name} },
		IsClosed: func() bool { return guest.cell == 0 || option.Context.Err() != nil },
		Close: func(context.Context) {
			if !stopCancel() {
				<-cancelled
			}
			aotOwners.Delete(id)
			cell := guest.cell
			guest.cell = 0
			l.close(cell, cancel)
		},
	}, nil
}

func aotProxy(owner uint64, scope uintptr, ctx uint32, this uint64, argc, argv uint32, out *uint64) (status uintptr) {
	entry, ok := aotOwners.Load(owner)
	if !ok {
		return 1
	}
	guest := entry.(*aotGuest)
	previous := guest.scope
	guest.scope = scope
	defer func() {
		guest.scope = previous
		if recover() != nil {
			status = 1
		}
	}()
	*out = guest.option.ProxyFunction(guest.option.Context, guest, ctx, this, argc, argv)
	return 0
}

type aotFunction struct {
	guest *aotGuest
	name  string
}

func (f aotFunction) Call(ctx context.Context, args ...uint64) ([]uint64, error) {
	if err := ctx.Err(); err != nil {
		return nil, err
	}
	var out uint64
	g := f.guest
	if g.library.call(g.cell, g.scope, unsafe.StringData(f.name), uintptr(len(f.name)),
		unsafe.SliceData(args), uintptr(len(args)), &out) != 0 {
		if err := ctx.Err(); err != nil {
			return nil, err
		}
		return nil, fmt.Errorf("qualification guest trapped in %s", f.name)
	}
	return []uint64{out}, nil
}

func (g *aotGuest) Size() uint32 {
	size := g.library.memory(g.cell, g.scope, 1, 0, nil, 0)
	if size < 0 {
		return 0
	}
	return uint32(size)
}

func (g *aotGuest) Grow(pages uint32) (uint32, bool) {
	before := g.library.memory(g.cell, g.scope, 2, 0, nil, pages)
	return uint32(before), before >= 0
}

func (g *aotGuest) Read(offset, length uint32) ([]byte, bool) {
	if size := g.Size(); offset > size || length > size-offset {
		return nil, false
	}
	data := make([]byte, length)
	return data, g.readInto(offset, data)
}

func (g *aotGuest) readInto(offset uint32, data []byte) bool {
	return g.library.memory(g.cell, g.scope, 3, offset, unsafe.SliceData(data), uint32(len(data))) == 0
}

func (g *aotGuest) Write(offset uint32, data []byte) bool {
	return g.library.memory(g.cell, g.scope, 4, offset, unsafe.SliceData(data), uint32(len(data))) == 0
}

func (g *aotGuest) ReadByte(offset uint32) (byte, bool) {
	var data [1]byte
	ok := g.readInto(offset, data[:])
	return data[0], ok
}

func (g *aotGuest) ReadUint32Le(offset uint32) (uint32, bool) {
	var data [4]byte
	ok := g.readInto(offset, data[:])
	return binary.LittleEndian.Uint32(data[:]), ok
}

func (g *aotGuest) ReadUint64Le(offset uint32) (uint64, bool) {
	var data [8]byte
	ok := g.readInto(offset, data[:])
	return binary.LittleEndian.Uint64(data[:]), ok
}

func (g *aotGuest) WriteByte(offset uint32, value byte) bool {
	return g.Write(offset, []byte{value})
}

func (g *aotGuest) WriteUint32Le(offset, value uint32) bool {
	var data [4]byte
	binary.LittleEndian.PutUint32(data[:], value)
	return g.Write(offset, data[:])
}

func (g *aotGuest) WriteUint64Le(offset uint32, value uint64) bool {
	var data [8]byte
	binary.LittleEndian.PutUint64(data[:], value)
	return g.Write(offset, data[:])
}

func TestAOTLibraryABI(t *testing.T) {
	path := *codeAOTLibrary
	if path == "" {
		t.Skip("requires the Code Mode qualification library")
	}
	if !filepath.IsAbs(path) {
		t.Fatal("qualification library path must be absolute")
	}
	lookup, closeLibrary, err := openAOTLibrary(path)
	if err != nil {
		t.Fatal(err)
	}
	defer closeLibrary()
	symbol, err := lookup("libap_codemode_abi")
	if err != nil {
		t.Fatal(err)
	}
	type abiInfo struct {
		size  uint32
		major uint16
		minor uint16
		caps  uint64
	}
	var abi func(*abiInfo) int32
	purego.RegisterFunc(&abi, symbol)
	var got abiInfo
	if status := abi(&got); status != 0 || got != (abiInfo{size: uint32(unsafe.Sizeof(got)), major: 1}) {
		t.Fatalf("Code Mode qualification ABI = %+v, status %d", got, status)
	}
}

func TestAOTGuestReentrantExport(t *testing.T) {
	if qualifyCodeGuest == nil {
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
