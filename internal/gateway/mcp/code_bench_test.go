package mcp

import (
	"context"
	"encoding/json"
	"testing"
)

func BenchmarkCodeCell(b *testing.B) {
	e := newCodeEngine(&Server{home: b.TempDir()})
	cat := newCatalog()
	cat.add(toolCatalogEntry{name: "echo", call: func(_ context.Context, data json.RawMessage) (json.RawMessage, error) {
		return data, nil
	}})
	for _, bc := range []struct{ name, script string }{
		{"return", "return 42;"},
		{"parallel", "const [a, b] = await Promise.all([tools.echo(40), tools.echo(2)]); return a + b;"},
	} {
		b.Run(bc.name, func(b *testing.B) {
			b.ReportAllocs()
			for range b.N {
				ctx, cancel := context.WithCancel(b.Context())
				cell := &codeCell{e: e, ctx: ctx, cancel: cancel}
				out := cell.run(cat, bc.script)
				cancel()
				if out.Error != "" || out.Result != float64(42) {
					b.Fatal(out)
				}
			}
		})
	}
}
