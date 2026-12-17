package mcp

import (
	"context"
	"encoding/json"
	"errors"
	"flag"
	"strings"
	"testing"

	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/third_party/qjs"
)

var (
	codeCellCacheHome = flag.String("code-cell-cache-home", "", "retain the Code Mode compilation cache across benchmark processes")
	codeVMColdStart   = flag.Bool("code-vm-cold-start", false, "skip in-process VM cache priming for single-iteration benchmarks")
)

func openCodeCellMemory(t testing.TB, options qjs.Option) (*qjs.Runtime, qjs.Memory) {
	t.Helper()
	// Capture the instance through a benign callback to test its actual memory
	// limit independently of QuickJS's heap allocator.
	var memory qjs.Memory
	var undefined uint64
	options.ProxyFunction = func(_ context.Context, guest qjs.Memory, _ uint32, _ uint64, _, _ uint32) uint64 {
		memory = guest
		return undefined
	}
	rt, err := qjs.New(options)
	if err != nil {
		t.Fatal(err)
	}
	vm := rt.Context()
	value := vm.NewUndefined()
	undefined = value.Raw()
	vm.SetFunc("capture", func(*qjs.This) (*qjs.Value, error) { return nil, nil })
	result, err := vm.Eval("memory", qjs.Code("capture()"))
	value.Free()
	if err != nil {
		rt.Close()
		t.Fatal(err)
	}
	result.Free()
	if memory == nil {
		rt.Close()
		t.Fatal("callback did not expose instance memory")
	}
	return rt, memory
}

func growCodeCellToCap(t testing.TB, memory qjs.Memory) {
	t.Helper()
	const limit = 64 << 20
	const pageSize = 64 << 10
	pages, ok := memory.Grow(0)
	if !ok || pages >= limit/pageSize {
		t.Fatalf("initial pages = %d, ok = %v", pages, ok)
	}
	if _, ok := memory.Grow(limit/pageSize - pages); !ok || memory.Size() != limit {
		t.Fatalf("could not grow guest to exactly 64 MiB: %d bytes", memory.Size())
	}
}

func TestCodeCellLinearMemoryLimit(t *testing.T) {
	m, _ := testCodeServer(t)
	rt, memory := openCodeCellMemory(t, m.codeMode.runtimeOptions(t.Context()))
	defer rt.Close()
	growCodeCellToCap(t, memory)
	const limit = 64 << 20
	if _, ok := memory.Grow(1); ok || memory.Size() != limit {
		t.Fatalf("guest grew past 64 MiB: %d bytes", memory.Size())
	}
}

func BenchmarkCodeCellCap(b *testing.B) {
	m, _ := testCodeServer(b)
	options := m.codeMode.runtimeOptions(b.Context())
	warm, _ := openCodeCellMemory(b, options)
	warm.Close()
	b.Run("grow", func(b *testing.B) {
		for i := 0; i < b.N; i++ {
			b.StopTimer()
			rt, memory := openCodeCellMemory(b, options)
			b.StartTimer()
			growCodeCellToCap(b, memory)
			b.StopTimer()
			rt.Close()
		}
	})
	b.Run("reject", func(b *testing.B) {
		rt, memory := openCodeCellMemory(b, options)
		defer rt.Close()
		growCodeCellToCap(b, memory)
		for b.Loop() {
			if _, ok := memory.Grow(1); ok {
				b.Fatal("guest grew past 64 MiB")
			}
		}
		if memory.Size() != 64<<20 {
			b.Fatal("rejected growth changed the memory size")
		}
	})
	b.Run("touched62MiB", func(b *testing.B) {
		cat := newCatalog()
		for b.Loop() {
			cell := &codeCell{e: m.codeMode, ctx: b.Context()}
			out := cell.run(cat, codeTouchNearCap)
			if out.Error != "" || out.Result != float64(62<<20) {
				b.Fatal(out)
			}
		}
	})
	b.Run("guestOOM", func(b *testing.B) {
		cat := newCatalog()
		for b.Loop() {
			cell := &codeCell{e: m.codeMode, ctx: b.Context()}
			out := cell.run(cat, codeExceedCap)
			if !strings.Contains(out.Error, "memory") || out.Result != nil {
				b.Fatal(out)
			}
		}
	})
	b.Run("first33MiB", func(b *testing.B) { benchmarkCodeCellAllocation(b, options, false) })
	b.Run("second33MiB", func(b *testing.B) { benchmarkCodeCellAllocation(b, options, true) })
}

func benchmarkCodeCellAllocation(b *testing.B, options qjs.Option, timeRefusal bool) {
	const first = "globalThis.first = new Uint8Array(33 * 1024 * 1024); first.byteLength"
	const second = "new Uint8Array(33 * 1024 * 1024).byteLength"
	b.StopTimer()
	for range b.N {
		rt, err := qjs.New(options)
		if err != nil {
			b.Fatal(err)
		}
		vm := rt.Context()
		if !timeRefusal {
			b.StartTimer()
		}
		value, err := vm.Eval("first allocation", qjs.Code(first))
		b.StopTimer()
		if err != nil {
			rt.Close()
			b.Fatal(err)
		}
		got := value.Int32()
		value.Free()
		if got != 33<<20 {
			rt.Close()
			b.Fatalf("first allocation = %d bytes", got)
		}
		if timeRefusal {
			b.StartTimer()
			value, err = vm.Eval("second allocation", qjs.Code(second))
			b.StopTimer()
			if value != nil {
				value.Free()
			}
			if err == nil || !strings.Contains(err.Error(), "memory") {
				rt.Close()
				b.Fatalf("second allocation: %v", err)
			}
		}
		rt.Close()
	}
}

func BenchmarkCodeCell(b *testing.B) {
	m, _ := testCodeServer(b)
	if *codeCellCacheHome != "" {
		m.home = *codeCellCacheHome
	}
	const chat = "benchmark"
	if _, err := m.store.DB.ExecContext(b.Context(), "INSERT INTO sessions(id, tools) VALUES (?, 1)", chat); err != nil {
		b.Fatal(err)
	}
	cat := newCatalog()
	const user = "owner@example.com"
	cat.add(toolCatalogEntry{name: "echo", description: "Return the supplied integer", call: func(ctx context.Context, data json.RawMessage) (json.RawMessage, error) {
		if actor, ok := session.ActorFrom(ctx); !ok || actor.Chat != chat || actor.User != user {
			return nil, errors.New("missing benchmark actor")
		}
		return data, nil
	}})
	for _, bc := range []struct{ name, script string }{
		{"return", "return 42;"},
		{"parallel", "if (!ALL_TOOLS.some(tool => tool.name === 'echo')) throw Error('catalog'); const [a, b] = await Promise.all([tools.echo(40), tools.echo(2)]); return a + b;"},
	} {
		b.Run(bc.name, func(b *testing.B) {
			actorCtx := session.WithActor(b.Context(), session.Actor{Chat: chat, Agent: "claude", User: user})
			b.ReportAllocs()
			b.ResetTimer()
			for range b.N {
				ctx, cancel := context.WithCancel(actorCtx)
				cell := &codeCell{e: m.codeMode, chat: chat, ctx: ctx, cancel: cancel}
				out := cell.run(cat, bc.script)
				cancel()
				if out.Error != "" || out.Result != float64(42) {
					b.Fatal(out)
				}
			}
		})
	}
}

// BenchmarkCodeVM matches the native engine-only benchmark in rustlibs/codemode/bench.
func BenchmarkCodeVM(b *testing.B) {
	m, _ := testCodeServer(b)
	options := m.codeMode.runtimeOptions(b.Context())
	if !*codeVMColdStart {
		warm, err := qjs.New(options)
		if err != nil {
			b.Fatal(err)
		}
		warm.Close()
	}
	b.ResetTimer()
	for range b.N {
		rt, err := qjs.New(options)
		if err != nil {
			b.Fatal(err)
		}
		value, err := rt.Context().Eval("<cell>", qjs.Code("42"))
		if err != nil {
			rt.Close()
			b.Fatal(err)
		}
		result := value.Int32()
		value.Free()
		rt.Close()
		if result != 42 {
			b.Fatal(result)
		}
	}
}
