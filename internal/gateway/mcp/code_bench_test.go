package mcp

import (
	"context"
	"encoding/json"
	"testing"

	"github.com/FourCoreLabs/qjs"
)

func BenchmarkCodeCell(b *testing.B) {
	m, _ := testCodeServer(b)
	const chat = "benchmark"
	if _, err := m.store.DB.ExecContext(b.Context(), "INSERT INTO sessions(id, tools) VALUES (?, 1)", chat); err != nil {
		b.Fatal(err)
	}
	cat := newCatalog()
	cat.add(toolCatalogEntry{name: "echo", description: "Return the supplied integer", call: func(_ context.Context, data json.RawMessage) (json.RawMessage, error) {
		return data, nil
	}})
	for _, bc := range []struct{ name, script string }{
		{"return", "return 42;"},
		{"parallel", "if (!ALL_TOOLS.some(tool => tool.name === 'echo')) throw Error('catalog'); const [a, b] = await Promise.all([tools.echo(40), tools.echo(2)]); return a + b;"},
	} {
		b.Run(bc.name, func(b *testing.B) {
			b.ReportAllocs()
			for range b.N {
				ctx, cancel := context.WithCancel(b.Context())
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
