package gateway

import (
	"bytes"
	_ "embed"
	"io"
	"net/http"
	"strings"

	"golang.org/x/net/html"
)

//go:embed rich_html.js
var richHTMLBootstrap string

func wantsRichHTML(r *http.Request) bool {
	return callerOf(r.Context()) == callerBrowser && r.URL.Query().Get("view") == "html"
}

func writeRichHTML(w http.ResponseWriter, data []byte) {
	h := w.Header()
	h.Set("Content-Type", "text/html; charset=utf-8")
	h.Set("Content-Disposition", "inline")
	h.Set("Cache-Control", "no-store")
	h.Set("X-Content-Type-Options", "nosniff")
	h.Set("Referrer-Policy", "no-referrer")
	h.Set("Content-Security-Policy", "sandbox allow-scripts; default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data: blob:; font-src data: blob:; connect-src 'none'; base-uri 'none'; form-action 'none'; frame-ancestors 'self'")
	offset := richHTMLBootstrapOffset(data)
	_, _ = w.Write(data[:offset])
	_, _ = io.WriteString(w, "<script>"+richHTMLBootstrap+"</script>")
	_, _ = w.Write(data[offset:])
}

func richHTMLBootstrapOffset(data []byte) int {
	offset := len(data) - len(bytes.TrimPrefix(data, []byte("\xef\xbb\xbf")))
	z := html.NewTokenizer(bytes.NewReader(data[offset:]))
	// Stop as soon as the parser opens an implicit head or the real head is found.
	fallback := offset
	for {
		kind := z.Next()
		end := offset + len(z.Raw())
		switch kind {
		case html.CommentToken:
		case html.DoctypeToken:
			fallback = end
		case html.TextToken:
			if strings.Trim(string(z.Raw()), " \t\n\r\f") != "" {
				return offset
			}
			fallback = end
		case html.StartTagToken, html.SelfClosingTagToken:
			name, _ := z.TagName()
			switch string(name) {
			case "html":
				fallback = end
			case "head":
				return end
			default:
				return offset
			}
		case html.EndTagToken:
			name, _ := z.TagName()
			switch string(name) {
			case "head", "body", "html", "br":
				return offset
			}
		case html.ErrorToken:
			return fallback
		}
		offset = end
	}
}
