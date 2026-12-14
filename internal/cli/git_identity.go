package cli

import (
	"bufio"
	"context"
	"errors"
	"fmt"
	"net/http"
	"net/url"
	"path/filepath"
	"strings"

	"github.com/olegpustovit/agentpack/internal/gateway"
	"github.com/olegpustovit/agentpack/internal/native"
	"github.com/spf13/cobra"
)

const gitIdentitiesAPI = "/api/git-identities"
const gitBindingTargetAPI = "/api/git-identity-bindings/target"
const gitBindingTargetHelp = "TARGET is a folder path, host/owner/repo, or a quoted host/owner/*. Prefix an ambiguous relative folder with ./."

type gitIdentityList struct {
	Default    string                    `json:"default"`
	Identities []gateway.GitIdentityInfo `json:"identities"`
}

func (list gitIdentityList) find(id string) (gateway.GitIdentityInfo, bool) {
	for _, item := range list.Identities {
		if item.ID == id {
			return item, true
		}
	}
	return gateway.GitIdentityInfo{}, false
}

func listGitIdentities(ctx context.Context) (gitIdentityList, error) {
	var list gitIdentityList
	err := gatewayCall(ctx, http.MethodGet, gitIdentitiesAPI, nil, &list)
	return list, err
}

func (runner Runner) gitCommand() *cobra.Command {
	git := &cobra.Command{Use: "git", Short: "Manage Git identities for agent sessions"}
	identity := &cobra.Command{Use: "identity", Short: "Manage Vault Git identities"}
	git.AddCommand(identity)

	identity.AddCommand(&cobra.Command{
		Use: "list", Short: "List Git identities", Args: cobra.NoArgs,
		RunE: func(cmd *cobra.Command, _ []string) error {
			list, err := listGitIdentities(cmd.Context())
			if err != nil {
				return err
			}
			for _, item := range list.Identities {
				fields := []string{item.ID, item.Label, fmt.Sprintf("%s <%s>", item.Name, item.Email)}
				if item.ID == list.Default {
					fields = append(fields, "(default)")
				}
				if item.Key != nil {
					fields = append(fields, item.Key.Fingerprint)
				}
				if item.GitHub != nil {
					fields = append(fields, "GitHub: "+item.GitHub.Login)
				}
				if _, err := fmt.Fprintln(cmd.OutOrStdout(), strings.Join(fields, "\t")); err != nil {
					return err
				}
			}
			return nil
		},
	})

	input := gateway.GitIdentityInput{Key: "create"}
	var keyFile string
	var noKey bool
	add := &cobra.Command{
		Use: "add LABEL", Short: "Create a Git identity", Args: cobra.ExactArgs(1),
		RunE: func(cmd *cobra.Command, args []string) error {
			request := input
			request.Label = args[0]
			switch {
			case noKey:
				request.Key = "none"
			case cmd.Flags().Changed("key"):
				key, err := native.ReadSSHPrivateKeyInput(keyFile)
				if err != nil {
					return fmt.Errorf("read SSH private key: %w", err)
				}
				request.Key, request.PrivateKey = "paste", key
			}
			var added gateway.GitIdentityInfo
			if err := gatewayCall(cmd.Context(), http.MethodPost, gitIdentitiesAPI, request, &added); err != nil {
				return err
			}
			if added.Key != nil {
				_, err := fmt.Fprintln(cmd.OutOrStdout(), added.Key.PublicKey)
				return err
			}
			_, err := fmt.Fprintln(cmd.OutOrStdout(), added.ID)
			return err
		},
	}
	add.Flags().StringVar(&input.Name, "name", "", "Git author name")
	add.Flags().StringVar(&input.Email, "email", "", "Git author email")
	add.Flags().StringVar(&keyFile, "key", "", "read an SSH private key from this file")
	add.Flags().BoolVar(&noKey, "no-key", false, "create the identity without an SSH key")
	_ = add.MarkFlagRequired("name")
	_ = add.MarkFlagRequired("email")
	add.MarkFlagsMutuallyExclusive("key", "no-key")
	identity.AddCommand(add, &cobra.Command{
		Use: "default ID", Short: "Set the default Git identity (pass an empty ID to clear it)", Args: cobra.ExactArgs(1),
		RunE: func(cmd *cobra.Command, args []string) error {
			return gatewayCall(cmd.Context(), http.MethodPut, gitIdentitiesAPI+"/default", map[string]string{"id": args[0]}, nil)
		},
	})

	var yes bool
	remove := &cobra.Command{
		Use: "delete ID", Short: "Delete a Git identity and its bindings", Args: cobra.ExactArgs(1),
		RunE: func(cmd *cobra.Command, args []string) error {
			id := args[0]
			if !yes {
				if !interactiveTerminal(cmd.InOrStdin(), cmd.ErrOrStderr()) {
					return errors.New("deleting a Git identity without a terminal requires --yes")
				}
				list, err := listGitIdentities(cmd.Context())
				if err != nil {
					return err
				}
				item, found := list.find(id)
				if !found {
					return fmt.Errorf("Git identity %q is unavailable", id)
				}
				if err := confirmGitIdentityDelete(cmd, item.Label); err != nil {
					return err
				}
			}
			return gatewayCall(cmd.Context(), http.MethodDelete, gitIdentitiesAPI+"/"+url.PathEscape(id), nil, nil)
		},
	}
	remove.Flags().BoolVar(&yes, "yes", false, "delete without typing the identity label")
	identity.AddCommand(remove)

	git.AddCommand(
		&cobra.Command{
			Use: "bind TARGET ID", Short: "Bind a folder, repository or owner to a Git identity",
			Long: gitBindingTargetHelp, Args: cobra.ExactArgs(2),
			RunE: func(cmd *cobra.Command, args []string) error {
				scope, target, err := gitBindingTarget(args[0])
				if err != nil {
					return err
				}
				return gatewayCall(cmd.Context(), http.MethodPut, gitBindingTargetAPI,
					map[string]string{"scope": scope, "target": target, "identity": args[1]}, nil)
			},
		},
		&cobra.Command{
			Use: "unbind TARGET", Short: "Remove a folder, repository or owner binding",
			Long: gitBindingTargetHelp, Args: cobra.ExactArgs(1),
			RunE: func(cmd *cobra.Command, args []string) error {
				scope, target, err := gitBindingTarget(args[0])
				if err != nil {
					return err
				}
				return gatewayCall(cmd.Context(), http.MethodDelete, gitBindingTargetAPI,
					map[string]string{"scope": scope, "target": target}, nil)
			},
		},
		&cobra.Command{
			Use: "which [DIR]", Short: "Show the Git identity that applies in a folder", Args: cobra.MaximumNArgs(1),
			RunE: runGitIdentityWhich,
		},
	)
	return git
}

func confirmGitIdentityDelete(cmd *cobra.Command, label string) error {
	if _, err := fmt.Fprintf(cmd.ErrOrStderr(), "Type %q to delete this Git identity: ", label); err != nil {
		return err
	}
	input := bufio.NewScanner(cmd.InOrStdin())
	if input.Scan() && input.Text() == label {
		return nil
	}
	if err := input.Err(); err != nil {
		return fmt.Errorf("read confirmation: %w", err)
	}
	return errors.New("Git identity label did not match")
}

func gitBindingTarget(spec string) (scope, target string, err error) {
	switch scope, _ = gateway.ParseGitIdentityRemoteBinding(spec); scope {
	case "owner":
		return scope, strings.TrimSuffix(spec, "/*"), nil
	case "repo":
		return scope, spec, nil
	}
	if spec == "" {
		return "", "", errors.New("a binding target is required")
	}
	target, err = filepath.Abs(spec)
	return "folder", target, err
}

func runGitIdentityWhich(cmd *cobra.Command, args []string) error {
	dir := "."
	if len(args) > 0 {
		dir = args[0]
	}
	dir, err := filepath.Abs(dir)
	if err != nil {
		return err
	}
	var resolved gateway.ResolvedGitIdentity
	query := url.Values{"path": {dir}}
	ctx := cmd.Context()
	if err := gatewayCall(ctx, http.MethodGet, "/api/git-identity?"+query.Encode(), nil, &resolved); err != nil {
		return err
	}
	reason := gitIdentityReason(resolved)
	if resolved.Identity != "" {
		list, err := listGitIdentities(ctx)
		if err != nil {
			return err
		}
		if item, found := list.find(resolved.Identity); found {
			_, err := fmt.Fprintf(cmd.OutOrStdout(), "%s <%s> via %s\n", item.Label, item.Email, reason)
			return err
		}
	}
	_, err = fmt.Fprintln(cmd.OutOrStdout(), reason)
	return err
}

// Match reasonText in ui/src/features/git-identities/model.ts.
func gitIdentityReason(resolved gateway.ResolvedGitIdentity) string {
	switch resolved.Via {
	case "session":
		return "Chosen for this session"
	case "repo":
		if resolved.Target == "" {
			return "Set for this repository"
		}
		return "Set for " + resolved.Target
	case "owner":
		_, owner, ok := strings.Cut(resolved.Target, "/")
		if !ok {
			owner = resolved.Target
		}
		return "From All " + owner + " repositories"
	case "folder":
		return "Set for this folder"
	case "default":
		return "Your default"
	default:
		return "No identity: the machine's own git settings apply"
	}
}
