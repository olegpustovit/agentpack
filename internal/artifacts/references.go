package artifacts

import (
	"html"
	"net/url"
	"regexp"
	"strings"

	"github.com/yuin/goldmark"
	"github.com/yuin/goldmark/ast"
	"github.com/yuin/goldmark/text"
)

var harnessCoreLink = regexp.MustCompile(`<!--\s*harness-core-link:\s*source\s*=\s*(.*?)\s*-->`)

// LocalReferences returns the explicit local destinations in Markdown. Marked
// harness-core sources are relative to the checkout; Markdown links are not.
func LocalReferences(data []byte, visit func(target, relative string, checkoutRelative bool)) {
	for _, match := range harnessCoreLink.FindAllSubmatch(data, -1) {
		target := strings.Trim(strings.TrimSpace(string(match[1])), `"'`)
		if target != "" {
			visit(target, target, true)
		}
	}
	document := goldmark.DefaultParser().Parse(text.NewReader(data))
	_ = ast.Walk(document, func(node ast.Node, entering bool) (ast.WalkStatus, error) {
		if !entering {
			return ast.WalkContinue, nil
		}
		var destination []byte
		switch link := node.(type) {
		case *ast.Link:
			destination = link.Destination
		case *ast.Image:
			destination = link.Destination
		}
		if len(destination) != 0 {
			target := html.UnescapeString(string(destination))
			parsed, err := url.Parse(target)
			if err != nil {
				visit(target, target, false)
			} else if parsed.Scheme == "" && parsed.Host == "" && parsed.Path != "" {
				visit(target, parsed.Path, false)
			}
		}
		return ast.WalkContinue, nil
	})
}
