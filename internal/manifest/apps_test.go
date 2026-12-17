package manifest

import (
	"strings"
	"testing"
)

func TestAppConfigEditPreservesOtherManifestExpressions(t *testing.T) {
	authored := []byte("# Project header\nname = 'demo' # Keep me\nenv = { MODE = 'dev', TOKEN = { secret = true, optional = true } }\n\n[apps.web]\nrun = '''\necho multiline\n'''\n[apps.web.env]\nAPP_MODE = 'hello'\n# Keep this comment\n[dependencies]\n# Keep these settings\n")
	original, err := Parse(authored)
	if err != nil {
		t.Fatal(err)
	}
	if original.AppConfig.Env["TOKEN"].Value != nil || !original.AppConfig.Env["TOKEN"].Optional {
		t.Fatal("wrong Vault declaration")
	}
	delete(original.AppConfig.Apps, "web")
	original.AppConfig.Apps["api"] = AppSpec{Run: "echo api", URLPath: "/api/", GitIdentity: "giti-demo"}
	edited, err := EditAppConfig(authored, original.AppConfig)
	if err != nil {
		t.Fatal(err)
	}
	for _, want := range []string{"# Project header\nname = 'demo' # Keep me", "# Keep this comment\n[dependencies]\n# Keep these settings"} {
		if !strings.Contains(string(edited), want) {
			t.Fatalf("edited manifest lost %q", want)
		}
	}
	modified, err := Parse(edited)
	if err != nil {
		t.Fatal(err)
	}
	api := modified.AppConfig.Apps["api"]
	if len(modified.AppConfig.Apps) != 1 || api.URLPath != "/api/" || api.GitIdentity != "giti-demo" || !modified.AppConfig.Env["TOKEN"].Secret {
		t.Fatal("wrong app configuration after edit")
	}
}

func TestAppConfigRejectsPathEscapeAndSecretOverride(t *testing.T) {
	for _, app := range []AppSpec{
		{Run: "echo ok", Cwd: "../another"},
		{Run: "echo ok", URLPath: "/%2e%2e/internal"},
		{Run: "echo ok", Env: map[string]string{"PORT": "1234"}},
		{Run: "echo ok", Env: map[string]string{"TOKEN": "plain"}},
	} {
		config := AppConfig{Apps: map[string]AppSpec{"app": app}, Env: map[string]AppEnv{"TOKEN": {Secret: true}}}
		if config.Validate() == nil {
			t.Fatalf("accepted invalid app %+v", app)
		}
	}
}
