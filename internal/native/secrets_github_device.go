package native

import (
	"bufio"
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"regexp"
	"slices"
	"strings"
)

var (
	gitHubScope = regexp.MustCompile("^[a-z][a-z_:]{0,62}$")
	gitHubLogin = regexp.MustCompile("^[A-Za-z0-9][A-Za-z0-9-]{0,38}$")
)

func ValidGitHubScope(value string) bool { return gitHubScope.MatchString(value) }
func ValidGitHubLogin(value string) bool { return gitHubLogin.MatchString(value) }

type GitHubProfile struct {
	Login   string   `json:"login"`
	Name    string   `json:"name"`
	Emails  []string `json:"emails"`
	Noreply string   `json:"noreply"`
	Private bool     `json:"private"`
}

type GitHubSignIn struct {
	Profile GitHubProfile
	token   GitHubToken
	scopes  []string
}

func (s GitHubSignIn) Attach(secret *GitIdentitySecret) {
	if !strings.EqualFold(secret.GHLogin, s.Profile.Login) {
		secret.KeyOnGitHub = false
	}
	secret.GHToken, secret.GHLogin = s.token, s.Profile.Login
	secret.GHVerifiedEmails, secret.GHNoreply, secret.GHScopes = s.Profile.Emails, s.Profile.Noreply, s.scopes
}

func ReadGitHubDeviceSignIn(ctx context.Context, exe, dir string) (GitHubSignIn, error) {
	body, err := (GitHubToken{}).GHOutput(ctx, exe, dir, "read the sign-in token", "auth", "token", "--hostname", "github.com")
	if err != nil {
		return GitHubSignIn{}, err
	}
	token := NewGitHubToken(strings.TrimSpace(string(body)))
	clear(body)
	if !token.Valid() {
		return GitHubSignIn{}, errors.New("GitHub CLI returned no valid sign-in token")
	}
	body, err = token.GHOutput(ctx, exe, dir, "read the user profile", "api", "user", "--include")
	if err != nil {
		return GitHubSignIn{}, err
	}
	response, err := http.ReadResponse(bufio.NewReader(bytes.NewReader(body)), nil)
	if err != nil {
		return GitHubSignIn{}, errors.New("GitHub CLI returned an invalid user response")
	}
	defer response.Body.Close()
	body, err = io.ReadAll(response.Body)
	if err != nil {
		return GitHubSignIn{}, errors.New("GitHub CLI returned an unreadable user response")
	}
	var scopes []string
	for scope := range strings.SplitSeq(response.Header.Get("X-OAuth-Scopes"), ",") {
		if scope = strings.TrimSpace(scope); ValidGitHubScope(scope) {
			scopes = append(scopes, scope)
		}
	}
	var user struct {
		ID          int64
		Login, Name string
	}
	if json.Unmarshal(body, &user) != nil || user.ID <= 0 || !ValidGitHubLogin(user.Login) {
		return GitHubSignIn{}, errors.New("GitHub CLI returned an invalid user profile")
	}
	profile := GitHubProfile{
		Login: user.Login, Name: user.Name, Emails: []string{},
		Noreply: fmt.Sprintf("%d+%s@users.noreply.github.com", user.ID, user.Login),
	}
	body, err = token.GHOutput(ctx, exe, dir, "read the verified emails", "api", "user/emails", "--paginate", "--slurp")
	if err != nil {
		return GitHubSignIn{}, err
	}
	var pages [][]struct {
		Email, Visibility string
		Primary, Verified bool
	}
	if json.Unmarshal(body, &pages) != nil || pages == nil {
		return GitHubSignIn{}, errors.New("GitHub CLI returned invalid email data")
	}
	for _, email := range slices.Concat(pages...) {
		if email.Verified && ValidGitIdentityEmail(email.Email) {
			profile.Emails = append(profile.Emails, email.Email)
		}
		if email.Primary {
			profile.Private = email.Visibility != "public"
		}
	}
	return GitHubSignIn{Profile: profile, token: token, scopes: scopes}, nil
}
