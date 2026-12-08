package mcp

import (
	"context"
	"encoding/base64"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"os"
	"path/filepath"

	"github.com/modelcontextprotocol/go-sdk/mcp"
	"github.com/olegpustovit/agentpack/internal/network"
)

type mcpShowInput struct {
	Title     string             `json:"title" jsonschema:"Card heading."`
	Markdown  string             `json:"markdown,omitempty" jsonschema:"Card body as Markdown."`
	Table     *network.RichTable `json:"table,omitempty"`
	HTML      *string            `json:"html,omitempty" jsonschema:"A self-contained UTF-8 HTML document of 1 to 524288 bytes with inline CSS and scripts and embedded assets."`
	Height    *int               `json:"height,omitempty" jsonschema:"Initial HTML height in CSS pixels. Defaults to 320 and clamps to 80–2000."`
	ImagePath string             `json:"image_path,omitempty" jsonschema:"PNG, JPEG, GIF or WebP file on this machine, absolute or relative to the chat's folder."`
	Image     *struct {
		Data     string `json:"data" jsonschema:"Base64 image bytes."`
		MimeType string `json:"mime_type,omitempty"`
	} `json:"image,omitempty" jsonschema:"Inline image, when there is no file."`
}

func (m *Server) showTool(server *mcp.Server, cat *catalog) {
	addTool(m, server, cat, "show", "Visualize data with interactive HTML charts and dashboards inline in the current Agentpack chat using await tools.show({title, html}) in execute. In direct MCP, call show with title and html as arguments. Both forms require the calling ACP chat's credential. Publish the card before your final text reply. Use html for interactive content, markdown or table for text and tabular cards, and image or image_path for static screenshots. File links and script output are separate from cards. Supply a self-contained UTF-8 HTML document (1 to 524,288 bytes) with inline CSS and scripts and embedded assets. Browser requests for external resources are blocked. Use a fluid width, let content determine its height, and use the frame CSS variables --background, --foreground, and --primary for theming. The optional integer height is an initial hint in CSS pixels (default 320, clamped to 80–2000).", mutating, func(ctx context.Context, _ *mcp.CallToolRequest, in mcpShowInput) (*mcp.CallToolResult, struct {
		Shown bool `json:"shown"`
	}, error) {
		var out struct {
			Shown bool `json:"shown"`
		}
		self, _, err := m.caller(ctx)
		if errors.Is(err, errNotAChat) {
			return nil, out, errors.New("show is for a chat's agent: it adds a card to that chat")
		}
		if err != nil {
			return nil, out, err
		}
		block := network.RichBlock{Title: in.Title, Markdown: in.Markdown, Table: in.Table}
		var html []byte
		if in.HTML != nil {
			html = []byte(*in.HTML)
			if !network.ValidRichHTML(html) {
				return nil, out, errors.New("HTML must be 1 to 524288 bytes of UTF-8")
			}
			height := 320
			if in.Height != nil {
				height = min(max(*in.Height, network.MinRichHTMLHeight), network.MaxRichHTMLHeight)
			}
			block.HTML = &network.RichHTML{Title: in.Title, Height: height}
		} else if in.Height != nil {
			return nil, out, errors.New("height requires HTML")
		}
		var image []byte
		if in.ImagePath != "" || in.Image != nil {
			image, err = showImageBytes(self.Directory, in)
			if err != nil {
				return nil, out, err
			}
			block.Image = &network.RichImage{Mime: network.SniffBlobMIME(image)}
		}
		if err := block.Valid(); err != nil {
			return nil, out, err
		}
		path := "/api/sessions/" + url.PathEscape(self.ID) + "/conversation/"
		upload := func(data []byte) (string, error) {
			stored, err := callAPI[struct {
				SHA string `json:"sha"`
			}](ctx, m, "", http.MethodPost, path+"blobs", data)
			return "sha256:" + stored.SHA, err
		}
		if block.Image != nil {
			block.Image.Blob, err = upload(image)
			if err != nil {
				return nil, out, fmt.Errorf("image: %w", err)
			}
		}
		if block.HTML != nil {
			block.HTML.Blob, err = upload(html)
			if err != nil {
				return nil, out, fmt.Errorf("HTML: %w", err)
			}
		}
		if _, err := m.do(ctx, "", http.MethodPost, path+"show", block); err != nil {
			return nil, out, err
		}
		out.Shown = true
		return nil, out, nil
	})
}

// showImageBytes reads the image the agent named; only images the blob store accepts are shown.
func showImageBytes(folder string, in mcpShowInput) ([]byte, error) {
	var data []byte
	if in.Image != nil {
		if base64.StdEncoding.DecodedLen(len(in.Image.Data)) > network.MaxBlobBytes {
			return nil, errors.New("an image holds at most 20 MiB")
		}
		decoded, err := base64.StdEncoding.DecodeString(in.Image.Data)
		if err != nil {
			return nil, errors.New("image data is not base64")
		}
		data = decoded
	} else {
		name := in.ImagePath
		if !filepath.IsAbs(name) {
			name = filepath.Join(folder, name)
		}
		file, err := os.Open(name)
		if err != nil {
			return nil, fmt.Errorf("image_path: %w", err)
		}
		defer file.Close()
		if data, err = io.ReadAll(io.LimitReader(file, network.MaxBlobBytes+1)); err != nil {
			return nil, fmt.Errorf("image_path: %w", err)
		}
	}
	if len(data) == 0 || len(data) > network.MaxBlobBytes {
		return nil, errors.New("an image holds 1 byte to 20 MiB")
	}
	if network.SniffBlobMIME(data) == "" {
		return nil, errors.New("only PNG, JPEG, GIF and WebP images can be shown")
	}
	return data, nil
}
