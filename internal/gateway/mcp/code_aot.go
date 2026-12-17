//go:build (linux || darwin || windows) && (amd64 || arm64)

package mcp

import (
	"context"
	"encoding/binary"
	"errors"
	"fmt"
	"sync"
	"sync/atomic"
	"unsafe"

	"github.com/ebitengine/purego"
	"github.com/olegpustovit/agentpack/internal/native"
	"github.com/olegpustovit/agentpack/third_party/qjs"
)

var loadCodeMode sync.Once
var installedGuest func(qjs.Option) (*qjs.Guest, error)

func nativeCodeGuest(ctx context.Context) func(qjs.Option) (*qjs.Guest, error) {
	loadCodeMode.Do(func() {
		library := native.InstalledCodeMode(func(err error) { codeLoadFailure(ctx, err) })
		if library != nil {
			callback := purego.NewCallback(aotProxy)
			installedGuest = func(option qjs.Option) (*qjs.Guest, error) {
				return instantiateGuest(library, callback, option)
			}
		}
	})
	return installedGuest
}

type aotGuest struct {
	library *native.CodeMode
	cell    uintptr
	scope   uintptr
	option  qjs.Option
}

var aotOwnerID atomic.Uint64
var aotOwners sync.Map

func instantiateGuest(library *native.CodeMode, callback uintptr, option qjs.Option) (*qjs.Guest, error) {
	if !option.NoHostFS || !option.NoHostModules || !option.CloseOnContextDone ||
		option.StartFunctionName != "" || len(option.QuickJSWasmBytes) != 0 || option.MemoryLimit != codeMemoryLimit {
		return nil, errors.New("unsupported Code Mode guest options")
	}
	id := aotOwnerID.Add(1)
	guest := &aotGuest{library: library, option: option}
	var cancel uintptr
	if library.Open(id, callback, &guest.cell, &cancel) != 0 {
		return nil, errors.New("open Code Mode guest")
	}
	aotOwners.Store(id, guest)
	cancelled := make(chan struct{})
	stopCancel := context.AfterFunc(option.Context, func() {
		library.Cancel(cancel)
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
			library.Close(cell, cancel)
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
	if g.library.Call(g.cell, g.scope, unsafe.StringData(f.name), uintptr(len(f.name)),
		unsafe.SliceData(args), uintptr(len(args)), &out) != 0 {
		if err := ctx.Err(); err != nil {
			return nil, err
		}
		return nil, fmt.Errorf("Code Mode guest trapped in %s", f.name)
	}
	return []uint64{out}, nil
}

func (g *aotGuest) Size() uint32 {
	size := g.library.Memory(g.cell, g.scope, 1, 0, nil, 0)
	if size < 0 {
		return 0
	}
	return uint32(size)
}

func (g *aotGuest) Grow(pages uint32) (uint32, bool) {
	before := g.library.Memory(g.cell, g.scope, 2, 0, nil, pages)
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
	return g.library.Memory(g.cell, g.scope, 3, offset, unsafe.SliceData(data), uint32(len(data))) == 0
}

func (g *aotGuest) Write(offset uint32, data []byte) bool {
	return g.library.Memory(g.cell, g.scope, 4, offset, unsafe.SliceData(data), uint32(len(data))) == 0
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
