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
	"strings"

	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/session"
)

const (
	maxMessageImages        = 8
	maxMessageImageBytes    = 8 << 20
	messageRequestLimit     = 12 << 20 // Base64 plus JSON and message text.
	messageImageDescription = " The images field accepts up to 8 attachments, 8 MiB total."
)

var errMessageImageSize = errors.New("message images exceed 8 MiB total")

func messageRequestTooLarge(w http.ResponseWriter, r *http.Request) bool {
	if r.ContentLength <= messageRequestLimit {
		return false
	}
	http.Error(w, "request exceeds 12 MiB; message images can total at most 8 MiB before base64 encoding", http.StatusRequestEntityTooLarge)
	return true
}

type localImagePathsKey struct{}

type imageInput struct {
	Path string `json:"path,omitempty" jsonschema:"File on the sending chat's machine, absolute or relative to its folder. A human MCP client on the gateway's loopback origin can use absolute paths."`
	Data string `json:"data,omitempty" jsonschema:"Standard base64 image bytes or a base64 image data URL."`
	Blob string `json:"blob,omitempty" jsonschema:"Image SHA-256 from the sending chat's transcript, with or without the sha256: prefix."`
	Name string `json:"name,omitempty" jsonschema:"Optional attachment filename."`
}

type messageImageInput struct {
	Images []imageInput `json:"images,omitempty" jsonschema:"Up to 8 PNG, JPEG, GIF or WebP images, 8 MiB total. Give exactly one of path, data or blob per image."`
}

type messageImage struct {
	Name string `json:"name,omitempty"`
	Data []byte `json:"data"`
}

type promptImageRef struct {
	SHA  string `json:"sha"`
	Name string `json:"name,omitempty"`
}

type imagePrompt struct {
	Text   string           `json:"text"`
	Images []promptImageRef `json:"images"`
	Steer  bool             `json:"steer,omitempty"`
}

func (m *Server) messageImages(ctx context.Context, inputs []imageInput) ([]messageImage, error) {
	if len(inputs) == 0 {
		return nil, nil
	}
	if len(inputs) > maxMessageImages {
		return nil, errors.New("a message holds at most 8 images")
	}
	local, _ := ctx.Value(localImagePathsKey{}).(bool)
	var self session.SessionInfo
	if actor, _ := session.ActorFrom(ctx); actor.Chat != "" {
		var err error
		self, err = session.StoredSession(ctx, m.store.Reader, actor.Chat)
		if err != nil {
			return nil, err
		}
	}
	remaining := maxMessageImageBytes
	images := make([]messageImage, 0, len(inputs))
	for i, input := range inputs {
		if input.Path != "" && self.ID == "" && !local {
			return nil, errors.New("remote MCP clients must attach images as base64 or data URLs")
		}
		image, err := readMessageImage(m.home, self, input, remaining)
		if err != nil {
			return nil, fmt.Errorf("image %d: %w", i+1, err)
		}
		remaining -= len(image.Data)
		images = append(images, image)
	}
	return images, nil
}

func readMessageImage(home string, self session.SessionInfo, input imageInput, remaining int) (messageImage, error) {
	image := messageImage{Name: input.Name}
	if len(input.Name) > 255 {
		return image, errors.New("image name exceeds 255 bytes")
	}
	var err error
	var declaredMIME string
	switch {
	case input.Path != "" && input.Data == "" && input.Blob == "":
		path := input.Path
		if !filepath.IsAbs(path) {
			if self.Directory == "" {
				return image, errors.New("image path must be absolute outside a sending chat")
			}
			path = filepath.Join(self.Directory, path)
		}
		// Refuse devices and pipes before opening a file supplied by the caller.
		info, err := os.Stat(path)
		if err != nil || !info.Mode().IsRegular() {
			return image, errors.New("image path must name a readable regular file")
		}
		if info.Size() > int64(remaining) {
			return image, errMessageImageSize
		}
		file, err := os.Open(path)
		if err != nil {
			return image, errors.New("could not open image file")
		}
		defer file.Close()
		image.Data, err = io.ReadAll(io.LimitReader(file, int64(remaining)+1))
		if err != nil {
			return image, errors.New("could not read image file")
		}
		if image.Name == "" {
			image.Name = filepath.Base(path)
		}
	case input.Blob != "" && input.Path == "" && input.Data == "":
		if self.ID == "" {
			return image, errors.New("image blob must come from the sending chat")
		}
		sha, err := network.ValidateBlobSHA(strings.TrimPrefix(input.Blob, "sha256:"))
		if err != nil {
			return image, errors.New("invalid image blob SHA-256")
		}
		image.Data, err = network.ReadSessionBlob(filepath.Join(home, "network", "sessions", self.ID), sha)
		if err != nil {
			return image, errors.New("image blob is unavailable in the sending chat")
		}
	case input.Data != "" && input.Path == "" && input.Blob == "":
		encoded := input.Data
		if header, ok := strings.CutPrefix(encoded, "data:"); ok {
			mime, data, comma := strings.Cut(header, ",")
			declaredMIME, ok = strings.CutSuffix(mime, ";base64")
			if !comma || !ok || declaredMIME == "" {
				return image, errors.New("invalid base64 image data URL")
			}
			encoded = data
		}
		if len(encoded) > base64.StdEncoding.EncodedLen(remaining) {
			return image, errMessageImageSize
		}
		image.Data, err = base64.StdEncoding.DecodeString(encoded)
		if err != nil {
			return image, errors.New("invalid base64 image data")
		}
	default:
		return image, errors.New("give exactly one of path, data or blob")
	}
	if len(image.Data) > remaining {
		return image, errMessageImageSize
	}
	mime := network.SniffBlobMIME(image.Data)
	if mime == "" || declaredMIME != "" && declaredMIME != mime {
		return image, errors.New("image data must match PNG, JPEG, GIF or WebP")
	}
	image.Name = network.SanitizePromptImageName(image.Name)
	return image, nil
}

func validateMessageImages(images []messageImage) error {
	if len(images) > maxMessageImages {
		return errors.New("a message holds at most 8 images")
	}
	total := 0
	for _, image := range images {
		if len(image.Name) > 255 {
			return errors.New("image name exceeds 255 bytes")
		}
		total += len(image.Data)
		if total > maxMessageImageBytes {
			return errMessageImageSize
		}
		if network.SniffBlobMIME(image.Data) == "" {
			return errors.New("image data must match PNG, JPEG, GIF or WebP")
		}
	}
	return nil
}

// uploadPromptImages sends the bytes to the chosen machine's ordinary session blob route.
func (m *Server) uploadPromptImages(ctx context.Context, node, id string, images []messageImage) ([]promptImageRef, error) {
	refs := make([]promptImageRef, 0, len(images))
	for i, image := range images {
		uploaded, err := callAPI[promptImageRef](ctx, m, node, http.MethodPost, "/api/sessions/"+url.PathEscape(id)+"/conversation/blobs", image.Data)
		if err != nil {
			return nil, fmt.Errorf("upload image %d: %w", i+1, err)
		}
		uploaded.Name = image.Name
		refs = append(refs, uploaded)
	}
	return refs, nil
}
