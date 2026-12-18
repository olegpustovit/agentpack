package integration

import (
	"os"
	"slices"
	"strings"
	"testing"

	"github.com/goccy/go-yaml"
)

func TestReleaseDescriptionIncludesInstallCommandsAndAssets(t *testing.T) {
	t.Parallel()

	contents, err := os.ReadFile("../.goreleaser.yaml")
	if err != nil {
		t.Fatalf("read GoReleaser configuration: %v", err)
	}

	configuration := string(contents)
	required := []string{
		"## Install agentpack {{ .Version }}",
		"https://github.com/olegpustovit/agentpack/releases/download/{{ .Tag }}/agentpack-installer.sh | sh",
		`powershell -ExecutionPolicy ByPass -c "irm https://github.com/olegpustovit/agentpack/releases/download/{{ .Tag }}/agentpack-installer.ps1 | iex"`,
		"./scripts/render-installers.sh {{ .Version }} ./.release-assets/installers",
		"glob: ./.release-assets/installers/agentpack-installer.sh",
		"glob: ./.release-assets/installers/agentpack-installer.ps1",
		"https://github.com/olegpustovit/agentpack/releases/download/{{ .Tag }}/agentpack_{{ .Version }}_darwin_universal.dmg",
		"name_template: checksums.txt",
		`template: "https://github.com/olegpustovit/agentpack/releases/download/{{ .Tag }}/{{ .ArtifactName }}"`,
		"write only to `$HOME/.local/bin`",
		"do not modify shell profiles or `PATH`",
	}
	for _, expected := range required {
		if !strings.Contains(configuration, expected) {
			t.Errorf("GoReleaser configuration is missing release requirement %q", expected)
		}
	}
}

func TestReleaseChecksumsAndPublishesMacAssets(t *testing.T) {
	contents, err := os.ReadFile("../.goreleaser.yaml")
	if err != nil {
		t.Fatal(err)
	}
	type assets struct {
		ExtraFiles []struct{ Glob string } `yaml:"extra_files"`
	}
	var config struct{ Release, Checksum assets }
	if err := yaml.Unmarshal(contents, &config); err != nil {
		t.Fatal(err)
	}
	for name, section := range map[string]assets{"release": config.Release, "checksum": config.Checksum} {
		for _, suffix := range []string{"/agentpack_{{ .Version }}_darwin_universal.dmg", "/appcast.xml"} {
			if !slices.ContainsFunc(section.ExtraFiles, func(file struct{ Glob string }) bool {
				return strings.Contains(file.Glob, suffix)
			}) {
				t.Errorf("the GoReleaser %s must include the macOS asset %s", name, suffix)
			}
		}
	}
}

func TestReleaseBuildsGatewayUIBeforeEmbedding(t *testing.T) {
	t.Parallel()

	contents, err := os.ReadFile("../.goreleaser.yaml")
	if err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(string(contents), "hooks:\n    - make ui-stage\n") {
		t.Error("GoReleaser must run make ui-stage before building the embedded gateway UI")
	}
}

func TestReleaseRequiresPlatformGates(t *testing.T) {
	contents, err := os.ReadFile("../.github/workflows/release.yml")
	if err != nil {
		t.Fatal(err)
	}
	type step struct {
		Uses           string
		TimeoutMinutes int `yaml:"timeout-minutes"`
	}
	var workflow struct {
		Jobs map[string]struct {
			If             string   `yaml:"if"`
			Needs          []string `yaml:"needs"`
			TimeoutMinutes int      `yaml:"timeout-minutes"`
			Steps          []step
		} `yaml:"jobs"`
	}
	if err := yaml.Unmarshal(contents, &workflow); err != nil {
		t.Fatal(err)
	}
	for job, dependencies := range map[string][]string{
		"codex-windows":        nil,
		"native-build":         {"native-selection"},
		"native-qualification": {"native-selection", "native-build"},
		"native-pin":           {"native-build", "native-qualification"},
		"goreleaser":           {"native-pin"},
		"smoke":                {"goreleaser"},
		"macos-dmg":            {"goreleaser"},
		"publish":              {"smoke", "codex-windows", "macos-dmg"},
	} {
		config, ok := workflow.Jobs[job]
		if !ok || !slices.Equal(config.Needs, dependencies) || (job != "goreleaser" && job != "native-pin" && strings.Contains(config.If, "always()")) {
			t.Errorf("%s must run with successful dependencies %v, got %+v", job, dependencies, config)
		}
	}
	gate := workflow.Jobs["goreleaser"].If
	for _, required := range []string{
		"github.event_name == 'pull_request' && needs.native-pin.result == 'success'",
		"startsWith(github.ref, 'refs/tags/v') && needs.native-pin.result == 'skipped'",
		"github.event_name == 'workflow_dispatch' && inputs.mode == 'host-snapshot' && needs.native-pin.result == 'skipped'",
	} {
		if !strings.Contains(gate, required) {
			t.Errorf("GoReleaser dependency gate must include %q", required)
		}
	}

	for job, dependencies := range map[string][]string{
		"smoke":     {"goreleaser"},
		"macos-dmg": {"goreleaser"},
		"publish":   {"smoke", "codex-windows", "macos-dmg"},
	} {
		gate := workflow.Jobs[job].If
		if !strings.Contains(gate, "!cancelled()") {
			t.Errorf("%s must bypass the implicit success check for skipped transitive jobs", job)
		}
		for _, dependency := range dependencies {
			if !strings.Contains(gate, "needs."+dependency+".result == 'success'") {
				t.Errorf("%s must require an explicit success from %s", job, dependency)
			}
		}
	}

	smoke := workflow.Jobs["smoke"]
	if smoke.TimeoutMinutes != 20 {
		t.Errorf("release smoke job timeout = %d minutes, want 20", smoke.TimeoutMinutes)
	}
	if !slices.ContainsFunc(smoke.Steps, func(s step) bool {
		return strings.HasPrefix(s.Uses, "actions/setup-go@") && s.TimeoutMinutes == 5
	}) {
		t.Error("release smoke must bound Go setup to five minutes")
	}

	qualification := workflow.Jobs["native-qualification"].If
	for _, required := range []string{"github.event_name == 'push'", "startsWith(github.ref, 'refs/tags/lib/')"} {
		if !strings.Contains(qualification, required) {
			t.Errorf("native qualification gate must include %q", required)
		}
	}
	pinGate := workflow.Jobs["native-pin"].If
	if !strings.Contains(pinGate, "github.event_name == 'push' && needs.native-qualification.result == 'success'") ||
		!strings.Contains(pinGate, "github.event_name == 'pull_request' && needs.native-qualification.result == 'skipped'") {
		t.Error("independent library releases require successful qualification; only pull requests can skip it")
	}
}

func TestReleaseSignsDarwinLibrariesBeforePinning(t *testing.T) {
	contents, err := os.ReadFile("../.github/workflows/release.yml")
	if err != nil {
		t.Fatal(err)
	}
	var workflow struct {
		Jobs map[string]struct {
			Needs []string
			Steps []struct {
				If   string
				Run  string
				With map[string]string
			}
		}
	}
	if err := yaml.Unmarshal(contents, &workflow); err != nil {
		t.Fatal(err)
	}
	signed := false
	for _, step := range workflow.Jobs["native-build"].Steps {
		if strings.Contains(step.Run, "scripts/sign-macos-library.sh") {
			signed = step.If == "github.event_name == 'push' && startsWith(github.ref, 'refs/tags/lib/') && matrix.goos == 'darwin'"
		}
		if strings.HasPrefix(step.With["name"], "native-") && !signed {
			t.Fatal("Darwin tag artifacts must be signed before upload")
		}
	}
	if !signed || !slices.Contains(workflow.Jobs["native-pin"].Needs, "native-build") {
		t.Fatal("native pinning must wait for signed Darwin tag artifacts")
	}
}

func TestReleaseQualifiesUnpublishedNativeLibraries(t *testing.T) {
	contents, err := os.ReadFile("../.github/workflows/release.yml")
	if err != nil {
		t.Fatal(err)
	}
	type step struct {
		If, Run, Uses  string
		Env, With      map[string]string
		TimeoutMinutes int `yaml:"timeout-minutes"`
	}
	var workflow struct {
		Env map[string]string
		On  struct {
			Push     struct{ Tags []string }
			Dispatch struct {
				Inputs map[string]struct {
					Type    string
					Options []string
				}
			} `yaml:"workflow_dispatch"`
		}
		Jobs map[string]struct {
			If          string
			Permissions map[string]string
			Steps       []step
			Strategy    struct {
				FailFast *bool `yaml:"fail-fast"`
				Matrix   map[string]any
			}
			TimeoutMinutes int `yaml:"timeout-minutes"`
		}
	}
	if err := yaml.Unmarshal(contents, &workflow); err != nil {
		t.Fatal(err)
	}
	if !slices.Contains(workflow.On.Push.Tags, "lib/codemode/v[0-9]+.[0-9]+.[0-9]+*") {
		t.Fatal("Code Mode tags must trigger the five-target native release")
	}
	inputs := workflow.On.Dispatch.Inputs
	const dispatch = "github.event_name == 'workflow_dispatch' && inputs.mode == 'native-qualification'"
	if !slices.Contains(inputs["mode"].Options, "native-qualification") || inputs["native_tag"].Type != "string" ||
		!strings.Contains(workflow.Env["NATIVE_RELEASE_TAG"], dispatch+" && inputs.native_tag") {
		t.Fatal("native qualification dispatch must use the explicitly requested candidate tag")
	}
	selection := workflow.Jobs["native-selection"]
	build := workflow.Jobs["native-build"]
	qualify := workflow.Jobs["native-qualification"]
	targets, _ := build.Strategy.Matrix["include"].([]any)
	if build.Strategy.FailFast == nil || *build.Strategy.FailFast || len(targets) != 5 {
		t.Fatal("all five native targets must run independently")
	}
	for i, want := range [][2]string{{"linux", "amd64"}, {"linux", "arm64"}, {"darwin", "amd64"}, {"darwin", "arm64"}, {"windows", "amd64"}} {
		target, _ := targets[i].(map[string]any)
		if target["goos"] != want[0] || target["goarch"] != want[1] {
			t.Errorf("native target %d = %v, want %s/%s", i, target, want[0], want[1])
		}
	}
	if !strings.Contains(selection.If, dispatch) || strings.Contains(qualify.If, "workflow_dispatch") {
		t.Fatal("dispatch must select the library and qualify within the target build job")
	}
	if !slices.ContainsFunc(selection.Steps, func(s step) bool {
		return strings.Contains(s.Run, "${NATIVE_RELEASE_TAG:?") && strings.Contains(s.Run, `release-native.py select "$NATIVE_RELEASE_TAG"`)
	}) {
		t.Fatal("native dispatch must validate a nonempty tag before native runners start")
	}
	smoke, setup, parity, upload := -1, -1, -1, -1
	for i, s := range build.Steps {
		switch {
		case strings.Contains(s.Run, "release-native.py smoke-asset .release-assets/native-input"):
			smoke = i
		case strings.HasPrefix(s.Uses, "actions/setup-go@"):
			setup = i
		case strings.Contains(s.Run, `qualify-release-lib.sh "$NATIVE_RELEASE_TAG"`):
			parity = i
		case strings.HasPrefix(s.With["name"], "qualification-evidence-"):
			upload = i
		}
	}
	if smoke < 0 || setup <= smoke || parity <= setup || upload <= parity {
		t.Fatal("target must smoke the artifact before qualifying it and uploading evidence")
	}
	parityStep := build.Steps[parity]
	if !strings.Contains(parityStep.If, dispatch) || parityStep.If != build.Steps[setup].If ||
		!strings.Contains(parityStep.If, "matrix.goarch == 'amd64' && matrix.goos != 'windows'") ||
		!strings.Contains(parityStep.If, "needs.native-selection.outputs.library == 'codemode'") ||
		!strings.Contains(parityStep.If, "needs.native-selection.outputs.library == 'pm' && matrix.goos != 'linux'") ||
		parityStep.TimeoutMinutes != 30 || parityStep.Env["AGENTPACK_TEST_SECRETS_REQUIRE_CURRENT"] != "1" ||
		!strings.Contains(parityStep.Run, `assets=(.release-assets/native-input/libap_"$LIBRARY"-`) ||
		!strings.Contains(parityStep.Run, `"${assets[0]}"`) || !strings.Contains(parityStep.Run, "set -o pipefail") ||
		!strings.Contains(build.Steps[upload].If, "!cancelled()") {
		t.Fatal("dispatch must require bounded same-artifact parity and retain per-target evidence")
	}
	runners, _ := qualify.Strategy.Matrix["runner"].(string)
	if qualify.TimeoutMinutes != 30 || !strings.Contains(runners, `'["ubuntu-24.04", "windows-latest"]'`) ||
		!slices.ContainsFunc(qualify.Steps, func(s step) bool {
			return strings.HasPrefix(s.Uses, "actions/download-artifact@") && s.If == "" &&
				strings.Contains(s.With["name"], "native-windows-amd64") && strings.Contains(s.With["name"], "native-linux-amd64") &&
				s.With["path"] == ".release-assets/qualification-native"
		}) ||
		!slices.ContainsFunc(qualify.Steps, func(s step) bool {
			return strings.Contains(s.Run, `qualify-release-lib.sh "$NATIVE_RELEASE_TAG"`) &&
				strings.Contains(s.Env["LIBRARY"], "needs.native-selection.outputs.library") && s.Env["AGENTPACK_TEST_SECRETS_REQUIRE_CURRENT"] == "1" &&
				strings.Contains(s.Run, "windows_amd64.dll") && strings.Contains(s.Run, "linux_amd64.so") &&
				strings.Contains(s.Run, `.release-assets/qualification-native/libap_${LIBRARY}-$target`)
		}) {
		t.Fatal("library tags must qualify the smoked Linux artifact and PM must also qualify Windows")
	}
	if !slices.ContainsFunc(workflow.Jobs["native-build"].Steps, func(s step) bool {
		return strings.Contains(s.Run, "build-release-lib.sh") &&
			strings.Contains(s.Env["AGENTPACK_TEST_RELEASE_LIB"], "github.event_name != 'pull_request'")
	}) {
		t.Fatal("dispatch must exercise the selected crate tests")
	}
	for _, name := range []string{"native-selection", "native-build", "native-qualification"} {
		job := workflow.Jobs[name]
		if job.Permissions["contents"] == "write" || !slices.ContainsFunc(job.Steps, func(s step) bool {
			return strings.HasPrefix(s.Uses, "actions/checkout@") && s.With["persist-credentials"] == "false"
		}) {
			t.Errorf("%s must qualify with read-only checkout access", name)
		}
	}
	pin := workflow.Jobs["native-pin"]
	if strings.Contains(pin.If, "workflow_dispatch") || !slices.ContainsFunc(pin.Steps, func(s step) bool {
		return strings.Contains(s.Run, "gh release create") && s.If == "github.event_name == 'push' && startsWith(github.ref, 'refs/tags/lib/')"
	}) {
		t.Fatal("only an independent library tag may publish with release credentials")
	}
}

func TestReleaseIsolatesSignedMacOSSnapshot(t *testing.T) {
	contents, err := os.ReadFile("../.github/workflows/release.yml")
	if err != nil {
		t.Fatal(err)
	}
	type step struct {
		ID, If, Run string
		With        map[string]string
	}
	var workflow struct {
		On struct {
			Dispatch struct {
				Inputs map[string]struct {
					Type    string
					Default *bool
				}
			} `yaml:"workflow_dispatch"`
		}
		Jobs map[string]struct {
			If    string
			Steps []step
		}
	}
	if err := yaml.Unmarshal(contents, &workflow); err != nil {
		t.Fatal(err)
	}
	option := workflow.On.Dispatch.Inputs["sign_snapshot"]
	if option.Type != "boolean" || option.Default == nil || *option.Default {
		t.Fatal("snapshot signing must default to off")
	}
	dmgSteps := workflow.Jobs["macos-dmg"].Steps
	const dispatch = "github.event_name == 'workflow_dispatch'"
	const authorized = "steps.snapshot-signing.outputs.enabled == 'true'"
	const push = "github.event_name == 'push'"
	if len(dmgSteps) == 0 || dmgSteps[0].ID != "snapshot-signing" ||
		dmgSteps[0].If != dispatch+" && inputs.mode == 'host-snapshot' && inputs.sign_snapshot" {
		t.Fatal("the DMG job must authorize explicit host-snapshot signing on every attempt before checkout")
	}
	for _, required := range []string{`$GITHUB_REF_TYPE != branch`, `$GITHUB_ACTOR != "$REPOSITORY_OWNER"`, `$TRIGGERING_ACTOR != "$REPOSITORY_OWNER"`} {
		if !strings.Contains(dmgSteps[0].Run, required) {
			t.Errorf("snapshot signing authorization is missing %q", required)
		}
	}
	var unsigned, signed, appcast, snapshot, release step
	for _, s := range dmgSteps {
		switch {
		case strings.Contains(s.Run, "build-macos-dmg.sh --unsigned"):
			unsigned = s
		case s.ID == "signed":
			signed = s
		case s.ID == "appcast":
			appcast = s
		case s.With["name"] == "signed-macos-snapshot":
			snapshot = s
		case s.With["name"] == "notarized-macos-dmg":
			release = s
		}
	}
	if unsigned.If != "github.event_name != 'push' && steps.snapshot-signing.outputs.enabled != 'true'" ||
		signed.If != push+" || ("+dispatch+" && "+authorized+")" ||
		!strings.Contains(signed.Run, `./scripts/build-macos-dmg.sh --signed-snapshot "$version" dist .release-assets/macos`) ||
		!strings.Contains(signed.Run, `./scripts/build-macos-dmg.sh --release "$GITHUB_REF_NAME" dist .release-assets/macos`) {
		t.Fatal("DMG smoke must sign only a product tag or an authorized snapshot")
	}
	if snapshot.If != dispatch+" && "+authorized || snapshot.With["path"] != ".release-assets/macos/*_signed_snapshot.dmg" ||
		release.If != push || appcast.If != push+" && steps.signed.outputs.stable == 'true'" ||
		!strings.Contains(workflow.Jobs["publish"].If, "&& "+push+" && startsWith(github.ref, 'refs/tags/v')") {
		t.Fatal("signed snapshots must stay separate from the product DMG, appcast and publication")
	}
}

func TestReleaseQualifiesInstalledPinsOnProductSmokeMatrix(t *testing.T) {
	contents, err := os.ReadFile("../.github/workflows/release.yml")
	if err != nil {
		t.Fatal(err)
	}
	type step struct {
		ID, If, Run, Uses string
		Env, With         map[string]string
	}
	var workflow struct {
		Jobs map[string]struct {
			If       string
			Needs    []string
			Outputs  map[string]string
			Steps    []step
			Strategy struct {
				Matrix struct {
					Include []map[string]string
				}
			}
		}
	}
	if err := yaml.Unmarshal(contents, &workflow); err != nil {
		t.Fatal(err)
	}
	const snapshot = "github.event_name == 'workflow_dispatch' && inputs.mode == 'host-snapshot'"
	const selection = snapshot + " && inputs.native_tag != ''"
	const approved = snapshot + " && needs.goreleaser.outputs.installed_native_tag != ''"
	build := workflow.Jobs["goreleaser"]
	if build.Outputs["installed_native_tag"] != "${{ steps.installed-native.outputs.tag }}" ||
		!slices.ContainsFunc(build.Steps, func(s step) bool {
			return s.ID == "installed-native" && s.If == selection && s.Env["INSTALLED_NATIVE_TAG"] == "${{ inputs.native_tag }}" &&
				strings.Contains(s.Run, `release-native.py select "$INSTALLED_NATIVE_TAG"`) &&
				strings.Contains(s.Run, "library=pm") && strings.Contains(s.Run, "--json isDraft")
		}) {
		t.Fatal("host snapshots must validate a published independent tag before building the product")
	}
	smoke := workflow.Jobs["smoke"]
	var targets []string
	for _, target := range smoke.Strategy.Matrix.Include {
		targets = append(targets, target["goos"]+"/"+target["goarch"])
	}
	archivePM := slices.IndexFunc(smoke.Steps, func(s step) bool {
		return strings.Contains(s.Run, "release-native.py archive dist smoke")
	})
	packagedPM := slices.IndexFunc(smoke.Steps, func(s step) bool {
		return s.If == "" && s.Env["AGENTPACK_TEST_PACKAGED_PM"] == "smoke" &&
			strings.Contains(s.Run, "release-native.py packaged-pm smoke") &&
			strings.Contains(s.Run, `qualify-release-lib.sh "lib/pm/v$(cat scripts/release-pm-version)" smoke/pm-qualification "$library"`)
	})
	if archivePM < 0 || packagedPM <= archivePM {
		t.Fatal("all smoke targets must qualify the verified packaged PM library")
	}
	if !slices.Equal(targets, []string{"linux/amd64", "linux/arm64", "darwin/amd64", "darwin/arm64", "windows/amd64"}) ||
		!slices.ContainsFunc(smoke.Steps, func(s step) bool {
			return s.If == approved && s.Env["INSTALLED_NATIVE_TAG"] == "${{ needs.goreleaser.outputs.installed_native_tag }}" &&
				strings.Contains(s.Run, `qualify-product-native.sh --upgrade "$INSTALLED_NATIVE_TAG" "$product"`) &&
				strings.Contains(s.Run, "smoke/ap.exe")
		}) {
		t.Fatal("installed pins must qualify with the archived product on all five smoke runners")
	}
	if !slices.ContainsFunc(smoke.Steps, func(s step) bool {
		return s.If == "always() && "+approved && strings.HasPrefix(s.Uses, "actions/upload-artifact@") &&
			s.With["name"] == "installed-pin-${{ matrix.goos }}-${{ matrix.goarch }}"
	}) {
		t.Fatal("the five installed-pin reports must be retained, including on failure")
	}
	const strictHarness = "(startsWith(needs.goreleaser.outputs.installed_native_tag, 'lib/harness/claude/') || startsWith(needs.goreleaser.outputs.installed_native_tag, 'lib/harness/codex/'))"
	checkout := slices.ContainsFunc(smoke.Steps, func(s step) bool {
		return strings.HasPrefix(s.Uses, "actions/checkout@") && s.With["persist-credentials"] == "false" &&
			s.With["fetch-depth"] == "${{ "+strictHarness+" && '0' || '1' }}"
	})
	node := slices.IndexFunc(smoke.Steps, func(s step) bool {
		return strings.HasPrefix(s.Uses, "actions/setup-node@") && s.If == snapshot+" && "+strictHarness && s.With["node-version"] == "24"
	})
	qualify := slices.IndexFunc(smoke.Steps, func(s step) bool {
		return strings.Contains(s.Run, "qualify-product-native.sh --upgrade")
	})
	if !checkout || node < 0 || node >= qualify {
		t.Fatal("Claude and Codex snapshot parity need rollback history and Node before the installed-pin fixture")
	}
	if !strings.Contains(workflow.Jobs["publish"].If, "github.event_name == 'push' && startsWith(github.ref, 'refs/tags/v')") ||
		strings.Contains(workflow.Jobs["native-pin"].If, "workflow_dispatch") {
		t.Fatal("installed-pin qualification must stay outside the publication paths")
	}
}

func TestReleaseRunsFullSuiteOnceAfterUIStaging(t *testing.T) {
	contents, err := os.ReadFile("../.goreleaser.yaml")
	if err != nil {
		t.Fatal(err)
	}
	var config struct{ Before struct{ Hooks []string } }
	if err := yaml.Unmarshal(contents, &config); err != nil {
		t.Fatal(err)
	}
	staged, tests := false, 0
	for _, hook := range config.Before.Hooks {
		if hook == "make ui-stage" {
			staged = true
		}
		if strings.HasPrefix(hook, "go test ./...") {
			tests++
			if !staged {
				t.Fatal("full suite must see the staged UI")
			}
		}
	}
	if tests != 1 {
		t.Fatalf("release before hooks have %d full suites, want one", tests)
	}
	contents, err = os.ReadFile("../.github/workflows/release.yml")
	if err != nil {
		t.Fatal(err)
	}
	var workflow struct {
		Jobs map[string]struct{ Steps []struct{ Run string } }
	}
	if err := yaml.Unmarshal(contents, &workflow); err != nil {
		t.Fatal(err)
	}
	for _, step := range workflow.Jobs["goreleaser"].Steps {
		if strings.Contains(step.Run, "go test ./...") {
			t.Fatal("workflow duplicates GoReleaser's full suite")
		}
	}
}

func TestReleaseQualifiesUnsignedRustHost(t *testing.T) {
	contents, err := os.ReadFile("../.github/workflows/release.yml")
	if err != nil {
		t.Fatal(err)
	}
	type step struct {
		If, Run, Uses string
		With          map[string]string
	}
	var workflow struct {
		Jobs map[string]struct {
			If          string
			Needs       []string
			Permissions map[string]string
			Steps       []step
			Strategy    struct {
				Matrix struct{ Include []map[string]string }
			}
		}
	}
	if err := yaml.Unmarshal(contents, &workflow); err != nil {
		t.Fatal(err)
	}
	inputs := workflow.Jobs["rust-host-inputs"]
	for _, gate := range []string{"github.event_name == 'workflow_dispatch'", "inputs.mode == 'rust-host-qualification'", "github.ref_type == 'branch'", "github.actor == github.repository_owner", "github.triggering_actor == github.repository_owner", "!inputs.sign_snapshot"} {
		if !strings.Contains(inputs.If, gate) {
			t.Errorf("Rust host dispatch is missing gate %q", gate)
		}
	}
	if !slices.ContainsFunc(inputs.Steps, func(s step) bool {
		return strings.Contains(s.Run, "ui-release-pin scripts/release-ui-pin.json") && strings.Contains(s.Run, "verify-ui-run")
	}) || !slices.ContainsFunc(inputs.Steps, func(s step) bool {
		return s.If == "inputs.mode == 'rust-host-qualification'" &&
			strings.Contains(s.Run, "grep -Fxq 'library=db'") && strings.Contains(s.Run, "publishedAt") &&
			strings.Contains(s.Run, "independent-asset") && strings.Contains(s.Run, "cat scripts/release-pm-version") &&
			strings.Contains(s.Run, "release-native.py ui-stage") && strings.Contains(s.Run, "--external-only")
	}) {
		t.Fatal("Rust host inputs must verify the published DB, PM and UI pins")
	}
	qualify := workflow.Jobs["rust-host-qualification"]
	var targets []string
	for _, target := range qualify.Strategy.Matrix.Include {
		targets = append(targets, target["goos"]+"/"+target["goarch"])
	}
	if !slices.Equal(qualify.Needs, []string{"rust-host-inputs"}) ||
		!slices.Equal(targets, []string{"linux/amd64", "linux/arm64", "darwin/amd64", "darwin/arm64", "windows/amd64"}) ||
		!slices.ContainsFunc(qualify.Steps, func(s step) bool {
			return s.If == "inputs.mode == 'rust-host-qualification'" && strings.Contains(s.Run, "python3 -u scripts/qualify-rust-host.py") &&
				strings.Contains(s.Run, "$DB_TAG == lib/db/v0.1.1") && strings.Contains(s.Run, "args+=(--require-bootstrap)")
		}) {
		t.Fatal("Rust host qualification must use the verified inputs on all five targets")
	}
	for _, name := range []string{"rust-host-inputs", "rust-host-qualification"} {
		job := workflow.Jobs[name]
		if job.Permissions["contents"] != "read" || slices.ContainsFunc(job.Steps, func(s step) bool {
			return strings.HasPrefix(s.Uses, "actions/setup-go@") || strings.Contains(s.Run, "gh release create") ||
				strings.Contains(s.Run, "codesign") || strings.Contains(s.Run, "notarytool")
		}) {
			t.Errorf("%s must qualify with read-only access and no Go, signing or publishing steps", name)
		}
	}
}
