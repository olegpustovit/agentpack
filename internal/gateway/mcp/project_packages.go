package mcp

import (
	"context"
	"encoding/json"
	"errors"
	"net/http"
	"net/url"

	"github.com/google/jsonschema-go/jsonschema"
	"github.com/modelcontextprotocol/go-sdk/mcp"
	"github.com/olegpustovit/agentpack/internal/registry"
	"github.com/olegpustovit/agentpack/internal/staging"
)

type mcpProjectPackageInput struct {
	mcpPackagesInput
	OperationID      string           `json:"operation_id" jsonschema:"A UUID or a 32-digit hexadecimal operation ID. Reuse it for retries."`
	Items            []mcpPackageItem `json:"items"`
	Name             string           `json:"name,omitempty"`
	PackageID        string           `json:"package_id,omitempty"`
	ExpectedRevision string           `json:"expected_revision,omitempty"`
}

type mcpPackageItem struct {
	ID          string `json:"id"`
	ContentHash string `json:"content_hash"`
}

type mcpSavedItem struct {
	ID       string `json:"id"`
	Name     string `json:"name"`
	Revision string `json:"revision"`
	State    string `json:"state"`
}

type mcpProjectArtifacts struct {
	Directory string `json:"directory"`
	Items     []struct {
		staging.ProjectArtifact
		Duplicates []staging.ArtifactDuplicate `json:"duplicates"`
		Saved      []mcpSavedItem              `json:"saved"`
	} `json:"items"`
	Extraction struct {
		Allowed bool   `json:"allowed"`
		Reason  string `json:"reason,omitempty"`
	} `json:"extraction"`
	Extracted []struct {
		ID          string   `json:"id"`
		Module      string   `json:"module"`
		Name        string   `json:"name"`
		Revision    string   `json:"revision"`
		Paths       []string `json:"paths"`
		ContentHash string   `json:"content_hash"`
	} `json:"extracted,omitempty"`
	DuplicateCheck string `json:"duplicate_check,omitempty"`
}

func registerProjectPackageTools(m *Server, server *mcp.Server, cat *catalog) {
	addTool(m, server, cat, "list_project_artifacts", "List local skills, commands, and agents in a known folder, including saved status and packaging blockers.", readOnly, func(ctx context.Context, _ *mcp.CallToolRequest, in mcpPackagesInput) (*mcp.CallToolResult, mcpProjectArtifacts, error) {
		out, err := callAPI[mcpProjectArtifacts](ctx, m, in.Node, http.MethodGet, "/api/projects/artifacts?directory="+url.QueryEscape(in.Directory), nil)
		return nil, out, projectPackageToolError(err)
	})
	destructive := false
	hints := mcp.ToolAnnotations{IdempotentHint: true, DestructiveHint: &destructive}
	addTool(m, server, cat, "save_project_package", "Copy selected local items to a new Library package or append a revision to a saved package. Use the returned spec with install_package.", hints, func(ctx context.Context, _ *mcp.CallToolRequest, in mcpProjectPackageInput) (*mcp.CallToolResult, registry.SavedPackage, error) {
		node := in.Node
		in.Node = ""
		out, err := callAPI[registry.SavedPackage](ctx, m, node, http.MethodPost, "/api/library/packages", in)
		return nil, out, projectPackageToolError(err)
	})
}

func constrainProjectPackageSchema(schema *jsonschema.Schema) {
	one, fortyEight, fiveTwelve := 1, 48, 512
	schema.Properties["directory"].MinLength = &one
	schema.Properties["node"].MinLength = &one
	schema.Properties["operation_id"].Pattern = "^[0-9a-fA-F]{32}$|^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$"
	schema.Properties["name"].Pattern = "^[a-z][a-z0-9]*(?:-[a-z0-9]+)*$"
	schema.Properties["name"].MaxLength = &fortyEight
	schema.Properties["package_id"].Pattern = "^[0-9a-f]{32}$"
	schema.Properties["expected_revision"].Pattern = "^[0-9a-f]{64}$"
	items := schema.Properties["items"]
	items.MinItems, items.MaxItems, items.UniqueItems = &one, &fiveTwelve, true
	items.Items.Properties["id"].MinLength = &one
	items.Items.Properties["content_hash"].Pattern = "^sha256-tree-v2:[0-9a-f]{64}$"
	schema.OneOf = []*jsonschema.Schema{
		{Required: []string{"name"}, Not: &jsonschema.Schema{AnyOf: []*jsonschema.Schema{{Required: []string{"package_id"}}, {Required: []string{"expected_revision"}}}}},
		{Required: []string{"package_id", "expected_revision"}, Not: &jsonschema.Schema{Required: []string{"name"}}},
	}
}

func projectPackageToolError(err error) error {
	var failure *apiError
	if !errors.As(err, &failure) {
		return err
	}
	var details struct {
		Code string `json:"code"`
	}
	if json.Unmarshal([]byte(failure.message), &details) == nil && details.Code != "" {
		return err
	}
	if failure.status == http.StatusNotFound {
		return errors.New("needs_update: The selected gateway lacks this capability or the owner account is required.")
	}
	return err
}
