package qjs

import (
	"context"
	_ "embed"
	"errors"
	"fmt"
	"sync"
	"time"

	"github.com/tetratelabs/wazero"
	"github.com/tetratelabs/wazero/api"
	wsp1 "github.com/tetratelabs/wazero/imports/wasi_snapshot_preview1"
	"github.com/tetratelabs/wazero/sys"
)

//go:embed qjs.wasm
var wasmBytes []byte

//go:embed qjs-ng.wasm
var wasmNGBytes []byte

type compiledImage struct {
	module      wazero.CompiledModule
	config      wazero.RuntimeConfig
	bytesHash   uint64
	closeOnDone bool
	maxPages    uint32
}

var (
	compiledShipping compiledImage
	compiledNG       compiledImage
	compiledCustom   compiledImage
	compilationMutex sync.Mutex
)

// Runtime wraps a QuickJS WebAssembly runtime with memory management.
type Runtime struct {
	guest    *Guest
	malloc   GuestFunction
	free     GuestFunction
	mem      *Mem
	option   Option
	handle   *Handle
	context  *Context
	registry *ProxyRegistry

	functions map[string]*cellFunction
}

// Guest is one Wasm instance owned by a Runtime. The factory supplies the
// host imports and a fresh instance for each call.
type Guest struct {
	Memory   Memory
	Lookup   func(string) GuestFunction
	Close    func(context.Context)
	IsClosed func() bool
}

type GuestFunction interface {
	Call(context.Context, ...uint64) ([]uint64, error)
}

type cellFunction struct {
	fn     GuestFunction
	active bool
}

func createGlobalCompiledModule(option Option) (wazero.CompiledModule, wazero.RuntimeConfig, error) {
	compilationMutex.Lock()
	defer compilationMutex.Unlock()

	// Each embedded image is immutable and has its own slot. Caller-supplied
	// bytes still need a hash before the custom slot can be reused.
	entry, image := &compiledShipping, wasmBytes
	var digest uint64
	switch {
	case len(option.QuickJSWasmBytes) > 0:
		entry, image = &compiledCustom, option.QuickJSWasmBytes
		digest = hashBytes(image)
	case option.QuickJSNG:
		entry, image = &compiledNG, wasmNGBytes
	}
	if entry.module != nil && entry.bytesHash == digest && !option.DisableBuildCache &&
		entry.closeOnDone == option.CloseOnContextDone && entry.maxPages == MaxMemoryPages {
		return entry.module, entry.config, nil
	}

	var cache wazero.CompilationCache
	if option.CacheDir == "" {
		cache = wazero.NewCompilationCache()
	} else {
		var err error
		cache, err = wazero.NewCompilationCacheWithDir(option.CacheDir)
		if err != nil {
			return nil, nil, fmt.Errorf("failed to create compilation cache with dir %s: %w", option.CacheDir, err)
		}
	}
	config := wazero.NewRuntimeConfig()
	if needsInterpreter() {
		config = wazero.NewRuntimeConfigInterpreter()
	}
	config = config.WithCompilationCache(cache).WithCloseOnContextDone(option.CloseOnContextDone)
	if MaxMemoryPages > 0 {
		config = config.WithMemoryLimitPages(MaxMemoryPages)
	}
	wrt := wazero.NewRuntimeWithConfig(option.Context, config)
	module, err := wrt.CompileModule(option.Context, image)
	if err != nil {
		_ = wrt.Close(context.Background())
		_ = cache.Close(context.Background())
		return nil, nil, fmt.Errorf("failed to compile qjs module: %w", err)
	}
	*entry = compiledImage{module, config, digest, option.CloseOnContextDone, MaxMemoryPages}
	return module, config, nil
}

// MaxMemoryPages caps each runtime's WASM linear memory, in 64 KiB pages, with a
// hard limit enforced by wazero (memory.grow fails and QuickJS reports an
// out-of-memory error). Zero means no cap. It is read under the compilation
// lock and is part of the compiled-module cache key, so a change takes effect
// on the next New. Write it with SetMaxMemoryPages: a plain assignment races
// with a concurrent New.
var MaxMemoryPages uint32

// maxWasm32Pages is wasm32's whole 4 GiB address space; wazero panics on a
// larger limit.
const maxWasm32Pages = 65536

// SetMaxMemoryPages sets MaxMemoryPages under the compilation lock, clamped to
// the wasm32 address space.
func SetMaxMemoryPages(pages uint32) {
	if pages > maxWasm32Pages {
		pages = maxWasm32Pages
	}
	compilationMutex.Lock()
	defer compilationMutex.Unlock()
	MaxMemoryPages = pages
}

/*
contextNanosleep is the WASI sleep of a runtime bound to a context.

WithSysNanosleep is a plain time.Sleep: a timer, os.sleep or an await on a
pending timer blocks the instance for the whole requested duration whatever
the context says, and CloseOnContextDone cannot fire because no wasm code
runs while the host sleeps. This sleep returns when the context ends, so the
instance resumes and the close-on-done check stops it.
*/
func contextNanosleep(ctx context.Context) sys.Nanosleep {
	return func(ns int64) {
		if ns <= 0 {
			return
		}
		timer := time.NewTimer(time.Duration(ns))
		defer timer.Stop()
		select {
		case <-timer.C:
		case <-ctx.Done():
		}
	}
}

// New creates a QuickJS runtime with optional configuration.
func New(options ...Option) (runtime *Runtime, err error) {
	var guest *Guest
	defer func() {
		if cause := AnyToError(recover()); cause != nil {
			runtime = nil
			err = fmt.Errorf("failed to create QJS runtime: %w", cause)
		}
		if err != nil && guest != nil {
			guest.Close(context.Background())
		}
	}()

	registry := NewProxyRegistry()
	option, err := getRuntimeOption(registry, options...)
	if err != nil {
		return nil, fmt.Errorf("failed to get runtime options: %w", err)
	}
	factory := option.InstantiateGuest
	if factory == nil {
		factory = instantiateWazeroGuest
	}
	guest, err = factory(option)
	if err != nil {
		return nil, fmt.Errorf("failed to instantiate QJS guest: %w", err)
	}
	runtime = &Runtime{option: option, context: &Context{Context: option.Context}, registry: registry, guest: guest}
	if option.CacheExportedFunctions {
		runtime.functions = make(map[string]*cellFunction)
	}
	runtime.initializeRuntime()
	return runtime, nil
}

func instantiateWazeroGuest(option Option) (_ *Guest, err error) {
	compiledModule, config, err := createGlobalCompiledModule(option)
	if err != nil {
		return nil, fmt.Errorf("failed to create global compiled module: %w", err)
	}
	wrt := wazero.NewRuntimeWithConfig(option.Context, config)
	success := false
	defer func() {
		if !success {
			_ = wrt.Close(context.Background())
		}
	}()
	if _, err := wsp1.Instantiate(option.Context, wrt); err != nil {
		return nil, fmt.Errorf("failed to instantiate WASI: %w", err)
	}
	proxy := func(ctx context.Context, module api.Module, jsCtx uint32, this uint64, argc, argv uint32) uint64 {
		return option.ProxyFunction(ctx, module.Memory(), jsCtx, this, argc, argv)
	}
	if _, err := wrt.NewHostModuleBuilder("env").NewFunctionBuilder().WithFunc(proxy).
		Export("jsFunctionProxy").Instantiate(option.Context); err != nil {
		return nil, fmt.Errorf("failed to setup host module: %w", err)
	}
	fsConfig := wazero.NewFSConfig()
	if !option.NoHostFS {
		fsConfig = fsConfig.WithDirMount(option.CWD, "/")
	}
	moduleConfig := wazero.NewModuleConfig().
		WithStartFunctions(option.StartFunctionName).
		WithSysWalltime().
		WithSysNanotime().
		WithFSConfig(fsConfig).
		WithStdout(option.Stdout).
		WithStderr(option.Stderr)
	if option.CloseOnContextDone {
		// A sleep must end with the context, or the deadline cannot stop a
		// runtime that is waiting on a timer.
		moduleConfig = moduleConfig.WithNanosleep(contextNanosleep(option.Context))
	} else {
		moduleConfig = moduleConfig.WithSysNanosleep()
	}

	module, err := wrt.InstantiateModule(option.Context, compiledModule, moduleConfig)
	if err != nil {
		return nil, fmt.Errorf("failed to instantiate module: %w", err)
	}
	success = true
	return &Guest{
		Memory: module.Memory(),
		Lookup: func(name string) GuestFunction { return module.ExportedFunction(name) },
		Close: func(ctx context.Context) {
			_ = module.Close(ctx)
			_ = wrt.Close(ctx)
		},
		IsClosed: module.IsClosed,
	}, nil
}

func (r *Runtime) Raw() uint64 {
	return r.handle.raw
}

// FreeQJSRuntime frees the QJS runtime.
func (r *Runtime) FreeQJSRuntime() {
	defer func() {
		err := AnyToError(recover())
		if err != nil {
			panic(fmt.Errorf("failed to free QJS runtime: %w", err))
		}
	}()

	r.Call("QJS_Free", r.handle.raw)
}

// Mem returns the WebAssembly memory interface for this runtime.
func (r *Runtime) Mem() *Mem {
	return r.mem
}

// String returns a string representation of the runtime.
func (r *Runtime) String() string {
	return fmt.Sprintf("QJSRuntime: %p", r)
}

// Close cleanly shuts down the runtime and frees all associated resources.
// It is best-effort and never panics: if the module was already closed (for
// example by wazero when the context ended with CloseOnContextDone), freeing
// the QJS runtime is skipped and the remaining resources are still released.
func (r *Runtime) Close() {
	if r == nil {
		return
	}

	// Free QJS runtime handle
	if r.handle != nil {
		if r.guest != nil && !r.guest.IsClosed() {
			func() {
				defer func() { _ = recover() }()
				r.FreeQJSRuntime()
			}()
		}

		r.handle = nil
	}

	// Drop proxies so host closures and their captured state can be collected.
	if r.registry != nil {
		r.registry.Clear()
		r.registry = nil
	}

	// Close the per-runtime wazero runtime: this closes the QJS module and the
	// WASI and "env" host modules, releasing their compiled code from the shared
	// engine. The shared compiled QJS module and compilation cache stay intact.
	closeCtx := context.Background()
	if r.context != nil && r.context.Context != nil {
		closeCtx = r.context.Context
	}

	if r.guest != nil {
		r.guest.Close(closeCtx)
		r.guest = nil
	}

	// Clear references
	r.context = nil
	r.functions = nil
	r.malloc = nil
	r.free = nil
	r.mem = nil
}

// Load executes a JavaScript file in the runtime's context.
func (r *Runtime) Load(file string, flags ...EvalOptionFunc) (*Value, error) {
	return r.context.Load(file, flags...)
}

// Eval executes JavaScript code in the runtime's context.
func (r *Runtime) Eval(file string, flags ...EvalOptionFunc) (*Value, error) {
	return r.context.Eval(file, flags...)
}

// Compile compiles JavaScript code to bytecode without executing it.
func (r *Runtime) Compile(file string, flags ...EvalOptionFunc) ([]byte, error) {
	return r.context.Compile(file, flags...)
}

// Context returns the JavaScript execution context for this runtime.
func (r *Runtime) Context() *Context {
	return r.context
}

// Call invokes a WebAssembly function by name with the given arguments.
func (r *Runtime) Call(name string, args ...uint64) *Handle {
	return NewHandle(r, r.call(name, args...))
}

// CallUnPack calls a WebAssembly function and unpacks the returned pointer.
func (r *Runtime) CallUnPack(name string, args ...uint64) (uint32, uint32) {
	return r.mem.UnpackPtr(r.Call(name, args...).raw)
}

// Malloc allocates memory in the WebAssembly linear memory and return a pointer to it.
func (r *Runtime) Malloc(size uint64) uint64 {
	ptrs, err := r.malloc.Call(r.context, size)
	if err != nil {
		panic(fmt.Errorf("failed to allocate memory: %w", err))
	}

	return ptrs[0]
}

// FreeHandle releases memory allocated in WebAssembly linear memory.
func (r *Runtime) FreeHandle(ptr uint64) {
	if _, err := r.free.Call(r.context, ptr); err != nil {
		panic(fmt.Errorf("failed to free memory: %w", err))
	}
}

// FreeJsValue frees a JavaScript value in the QuickJS runtime.
func (r *Runtime) FreeJsValue(val uint64) {
	r.Call("QJS_FreeValue", r.context.Raw(), val)
}

// NewBytesHandle creates a handle for byte data in WebAssembly memory.
func (r *Runtime) NewBytesHandle(b []byte) *Handle {
	if len(b) == 0 {
		return nil
	}

	ptr := r.Malloc(uint64(len(b)))
	r.mem.MustWrite(uint32(ptr), b)

	return NewHandle(r, ptr)
}

// NewStringHandle creates a handle for string data with null termination.
func (r *Runtime) NewStringHandle(v string) *Handle {
	// Allocate len+1 for null terminator
	ptr := r.Malloc(uint64(len(v) + 1))

	// Write string data
	r.mem.MustWrite(uint32(ptr), []byte(v))
	// Add null terminator
	r.mem.MustWrite(uint32(ptr)+uint32(len(v)), []byte{0})

	return NewHandle(r, ptr)
}

// initializeRuntime sets up the runtime components after module instantiation.
func (r *Runtime) initializeRuntime() {
	r.malloc = r.guest.Lookup("malloc")
	r.free = r.guest.Lookup("free")
	r.mem = &Mem{mem: r.guest.Memory}
	if r.option.NoHostModules {
		// Before New_QJS: the flag decides what the context registers.
		r.Call("QJS_SetNoHostModules", 1)
	}
	r.handle = r.Call(
		"New_QJS",
		uint64(r.option.MemoryLimit),
		uint64(r.option.MaxStackSize),
		uint64(r.option.MaxExecutionTime),
		uint64(r.option.GCThreshold),
	)

	r.context.handle = r.Call("QJS_GetContext", r.handle.raw)
	r.context.runtime = r
}

func (r *Runtime) call(name string, args ...uint64) uint64 {
	var fn GuestFunction
	cached := r.functions[name]
	if cached != nil && !cached.active {
		fn = cached.fn
	} else {
		// A reentrant host callback needs its own call handle while the
		// first invocation of this export is still on the stack.
		fn = r.guest.Lookup(name)
		if fn == nil {
			panic(fmt.Errorf("WASM function %s not found", name))
		}
		if cached == nil && r.functions != nil {
			cached = &cellFunction{fn: fn}
			r.functions[name] = cached
		}
	}
	if cached != nil && !cached.active {
		cached.active = true
		defer func() { cached.active = false }()
	}

	results, err := fn.Call(r.context, args...)
	if err != nil {
		// No Go stack: this panic can surface as the exception a script reads.
		panic(fmt.Errorf("failed to call %s: %w", name, err))
	}

	if len(results) == 0 {
		return 0
	}

	return results[0]
}

// Pool manages a collection of reusable QuickJS runtimes.
type Pool struct {
	pools      chan *Runtime
	size       int
	option     Option
	setupFuncs []func(*Runtime) error
	mu         sync.Mutex
}

// NewPool creates a new runtime pool with the specified size and configuration.
func NewPool(size int, option Option, setupFuncs ...func(*Runtime) error) *Pool {
	if size <= 0 {
		panic("pool size must be greater than 0")
	}

	p := &Pool{
		pools:      make(chan *Runtime, size),
		size:       size,
		option:     option,
		setupFuncs: setupFuncs,
	}

	return p
}

// Get returns a runtime from the pool or creates a new one if the pool is empty.
// The caller must call Put() to return the runtime when finished.
func (p *Pool) Get() (*Runtime, error) {
	if p == nil {
		return nil, errors.New("pool is nil")
	}

	// Try to get from pool first
	select {
	case rt := <-p.pools:
		return p.prepareRuntimeForUse(rt), nil
	// Pool is empty, need to create new runtime
	default:
	}

	// Double-check with lock to avoid race conditions
	p.mu.Lock()
	defer p.mu.Unlock()

	select {
	case rt := <-p.pools:
		return p.prepareRuntimeForUse(rt), nil
	default:
		return p.createNewRuntime()
	}
}

// Put returns the runtime back to the pool for reuse.
// If the pool is full, the runtime is closed to prevent resource leaks.
func (p *Pool) Put(rt *Runtime) {
	if rt == nil {
		return
	}

	// Update stack top before returning to pool
	if rt.handle != nil {
		rt.Call("QJS_UpdateStackTop", rt.handle.raw)
	}

	select {
	case p.pools <- rt:
		// Successfully returned to pool
	default:
		// Pool is full, close the runtime
		rt.Close()
	}
}

// prepareRuntimeForUse prepares a pooled runtime for use.
func (p *Pool) prepareRuntimeForUse(rt *Runtime) *Runtime {
	if rt != nil && rt.handle != nil {
		rt.Call("QJS_UpdateStackTop", rt.handle.raw)
	}

	return rt
}

// createNewRuntime creates a new runtime with setup functions applied.
func (p *Pool) createNewRuntime() (*Runtime, error) {
	rt, err := New(p.option)
	if err != nil {
		return nil, fmt.Errorf("failed to create new runtime: %w", err)
	}

	// Apply setup functions
	for i, setupFunc := range p.setupFuncs {
		err := setupFunc(rt)
		if err != nil {
			rt.Close()

			return nil, fmt.Errorf("setup function %d failed: %w", i, err)
		}
	}

	return rt, nil
}
