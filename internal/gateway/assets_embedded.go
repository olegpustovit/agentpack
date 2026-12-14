//go:build !agentpack_external_ui

package gateway

import (
	"embed"
	"io/fs"
)

//go:embed all:webdist
var webDist embed.FS

func init() {
	embeddedUI, _ = fs.Sub(webDist, "webdist")
}
