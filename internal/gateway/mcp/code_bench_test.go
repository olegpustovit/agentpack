package mcp

import (
	"context"
	"encoding/json"
	"errors"
	"flag"
	"testing"

	"github.com/FourCoreLabs/qjs"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/tetratelabs/wazero/api"
)

var codeCellCacheHome = flag.String("code-cell-cache-home", "", "retain the Code Mode compilation cache across benchmark processes")

func TestCodeCellLinearMemoryLimit(t *testing.T) {
	configureCodeVM()
	// Capture the instance through a benign callback to test its actual memory
	// limit independently of QuickJS's heap allocator.
	var memory api.Memory
	var undefined uint64
	rt, err := qjs.New(qjs.Option{
		Context: t.Context(), CloseOnContextDone: true, NoHostFS: true, NoHostModules: true,
		CacheDir: t.TempDir(), MemoryLimit: codeMemoryLimit,
		ProxyFunction: func(_ context.Context, module api.Module, _ uint32, _ uint64, _, _ uint32) uint64 {
			memory = module.Memory()
			return undefined
		},
	})
	if err != nil {
		t.Fatal(err)
	}
	defer rt.Close()
	vm := rt.Context()
	value := vm.NewUndefined()
	defer value.Free()
	undefined = value.Raw()
	vm.SetFunc("capture", func(*qjs.This) (*qjs.Value, error) { return nil, nil })
	result, err := vm.Eval("memory", qjs.Code("capture()"))
	if err != nil {
		t.Fatal(err)
	}
	result.Free()
	if memory == nil {
		t.Fatal("callback did not expose instance memory")
	}
	const limit = 64 << 20
	const pageSize = 64 << 10
	pages, ok := memory.Grow(0)
	if !ok || pages >= limit/pageSize {
		t.Fatalf("initial pages = %d, ok = %v", pages, ok)
	}
	if _, ok := memory.Grow(limit/pageSize - pages); !ok || memory.Size() != limit {
		t.Fatalf("could not grow guest to exactly 64 MiB: %d bytes", memory.Size())
	}
	if _, ok := memory.Grow(1); ok || memory.Size() != limit {
		t.Fatalf("guest grew past 64 MiB: %d bytes", memory.Size())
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
	configureCodeVM()
	options := qjs.Option{
		Context: b.Context(), CloseOnContextDone: true, NoHostFS: true, NoHostModules: true,
		CacheDir: b.TempDir(), MemoryLimit: codeMemoryLimit,
	}
	warm, err := qjs.New(options)
	if err != nil {
		b.Fatal(err)
	}
	warm.Close()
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
