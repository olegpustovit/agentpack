package integration

import (
	"debug/buildinfo"
	"debug/elf"
	"debug/macho"
	"fmt"
	"io"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"slices"
	"strings"
	"testing"

	"github.com/goccy/go-yaml"
)

func validateStateBuilds(contents []byte) error {
	var config struct {
		Builds []struct {
			Env     []string
			LDFlags []string
		}
	}
	if err := yaml.Unmarshal(contents, &config); err != nil {
		return err
	}
	if len(config.Builds) == 0 {
		return fmt.Errorf("missing product builds")
	}
	for _, build := range config.Builds {
		if !slices.Contains(build.Env, "CGO_ENABLED=0") {
			return fmt.Errorf("product builds must disable cgo")
		}
		if !slices.Contains(build.Env, "SOURCE_DATE_EPOCH=0") {
			return fmt.Errorf("deterministic Windows timestamp missing")
		}
		for _, entry := range build.Env {
			if strings.HasPrefix(entry, "CC=") || strings.HasPrefix(entry, "CGO_LDFLAGS=") {
				return fmt.Errorf("native compiler setting %q in product build", entry)
			}
		}
		if strings.Contains(strings.Join(build.LDFlags, " "), "-linkmode=external") {
			return fmt.Errorf("product builds cannot use an external linker")
		}
	}
	return nil
}

func TestReleaseStateBuildContract(t *testing.T) {
	contents, err := os.ReadFile("../.goreleaser.yaml")
	if err != nil {
		t.Fatal(err)
	}
	for _, tc := range []struct {
		name    string
		content []byte
		good    bool
	}{
		{"configured", contents, true},
		{"enabled", []byte(strings.Replace(string(contents), "CGO_ENABLED=0", "CGO_ENABLED=1", 1)), false},
		{"native-compiler", []byte(strings.Replace(string(contents), "- CGO_ENABLED=0", "- CGO_ENABLED=0\n      - CC=cc", 1)), false},
		{"variable-windows-timestamp", []byte(strings.Replace(string(contents), "SOURCE_DATE_EPOCH=0", "IGNORED_SOURCE_DATE_EPOCH=0", 1)), false},
	} {
		t.Run(tc.name, func(t *testing.T) {
			if err := validateStateBuilds(tc.content); (err == nil) != tc.good {
				t.Fatalf("validation result %v, want valid=%v", err, tc.good)
			}
		})
	}
}

func TestReleaseBinaryDependencies(t *testing.T) {
	dist := os.Getenv("AGENTPACK_RELEASE_DIST")
	if dist == "" {
		t.Skip("set AGENTPACK_RELEASE_DIST to inspect a built release")
	}
	for _, target := range []string{"linux_amd64", "linux_arm64", "darwin_amd64", "darwin_arm64", "windows_amd64"} {
		t.Run(target, func(t *testing.T) {
			binary := "ap"
			if strings.HasPrefix(target, "windows_") {
				binary += ".exe"
			}
			matches, err := filepath.Glob(filepath.Join(dist, "agentpack_"+target+"*", binary))
			if err != nil || len(matches) != 1 {
				t.Fatalf("missing unique binary for %s: %v %v", target, matches, err)
			}
			if os.Getenv("AGENTPACK_EXTERNAL_UI") == "1" {
				info, err := buildinfo.ReadFile(matches[0])
				if err != nil {
					t.Fatal(err)
				}
				external := false
				for _, setting := range info.Settings {
					if setting.Key == "-tags" {
						external = slices.Contains(strings.Split(setting.Value, ","), "agentpack_external_ui")
						break
					}
				}
				if !external {
					t.Fatal("pinned product host must exclude the embedded UI")
				}
			}
			var libraries []string
			switch {
			case strings.HasPrefix(target, "linux_"):
				file, err := elf.Open(matches[0])
				if err != nil {
					t.Fatal(err)
				}
				defer file.Close()
				// The PM loader uses glibc's dlopen with cgo disabled.
				interpreter := ""
				for _, program := range file.Progs {
					if program.Type == elf.PT_INTERP {
						data, err := io.ReadAll(program.Open())
						if err != nil {
							t.Fatal(err)
						}
						interpreter = strings.TrimSuffix(string(data), "\x00")
					}
				}
				want := "/lib64/ld-linux-x86-64.so.2"
				if target == "linux_arm64" {
					want = "/lib/ld-linux-aarch64.so.1"
				}
				if interpreter != want {
					t.Fatalf("Linux interpreter = %q, want %q", interpreter, want)
				}
				libraries, err = file.ImportedLibraries()
				if err != nil {
					t.Fatal(err)
				}
				for _, library := range libraries {
					if !slices.Contains([]string{"libc.so.6", "libdl.so.2", "libpthread.so.0"}, library) {
						t.Errorf("unexpected Linux shared dependency: %s", library)
					}
				}
			case strings.HasPrefix(target, "darwin_"):
				file, err := macho.Open(matches[0])
				if err != nil {
					t.Fatal(err)
				}
				defer file.Close()
				libraries, err = file.ImportedLibraries()
				if err != nil {
					t.Fatal(err)
				}
			default:
				// debug/pe.ImportedLibraries is unimplemented; LLVM/GNU inspect
				// the complete import table, including ordinal-only libraries.
				args := []string{"-p", matches[0]}
				tool := "objdump"
				if runtime.GOOS == "darwin" {
					tool = "xcrun"
					args = append([]string{"llvm-objdump"}, args...)
				}
				output, err := exec.Command(tool, args...).CombinedOutput()
				if err != nil {
					t.Fatalf("inspect Windows imports: %v: %s", err, output)
				}
				for line := range strings.SplitSeq(string(output), "\n") {
					fields := strings.Fields(line)
					if len(fields) == 3 && fields[0] == "DLL" && fields[1] == "Name:" {
						libraries = append(libraries, fields[2])
					}
				}
				if len(libraries) == 0 {
					t.Fatal("Windows import inspection returned no libraries")
				}

			}
			for _, library := range libraries {
				if strings.Contains(strings.ToLower(library), "sqlite") {
					t.Errorf("shared SQLite dependency: %s", library)
				}
			}
		})
	}
}

func TestReleaseChecksEveryPlatform(t *testing.T) {
	contents, err := os.ReadFile("../.github/workflows/release.yml")
	if err != nil {
		t.Fatal(err)
	}
	var workflow struct {
		Jobs map[string]struct {
			Strategy struct {
				Matrix struct {
					Include []struct{ Goos, Goarch string }
				}
			}
		}
	}
	if err := yaml.Unmarshal(contents, &workflow); err != nil {
		t.Fatal(err)
	}
	targets := map[string]int{}
	for _, target := range workflow.Jobs["smoke"].Strategy.Matrix.Include {
		targets[target.Goos+"_"+target.Goarch]++
	}
	for _, target := range []string{"linux_amd64", "linux_arm64", "darwin_amd64", "darwin_arm64", "windows_amd64"} {
		if targets[target] != 1 {
			t.Errorf("smoke must cover %s exactly once", target)
		}
	}
}

func TestReleaseSmokeInputsKeepTheCheckoutClean(t *testing.T) {
	contents, err := os.ReadFile("../.github/workflows/release.yml")
	if err != nil {
		t.Fatal(err)
	}
	var workflow struct {
		Jobs map[string]struct {
			Env   map[string]string
			Steps []struct {
				Uses string
				With struct{ Path string }
			}
		}
	}
	if err := yaml.Unmarshal(contents, &workflow); err != nil {
		t.Fatal(err)
	}
	publish := workflow.Jobs["publish"]
	const prefix = "${{ github.workspace }}/"
	value := publish.Env["AGENTPACK_SMOKED_DIR"]
	if !strings.HasPrefix(value, prefix) {
		t.Fatalf("unrecognised smoke input directory: %s", value)
	}
	path := strings.TrimPrefix(value, prefix)
	if output, err := exec.Command("git", "-C", "..", "check-ignore", "--no-index", path+"/probe").CombinedOutput(); err != nil {
		t.Fatalf("publishing inputs must be ignored to preserve the tested VCS build metadata: %v %s", err, output)
	}
	for _, step := range publish.Steps {
		if strings.HasPrefix(step.Uses, "actions/download-artifact@") && step.With.Path == path {
			return
		}
	}
	t.Fatal("publishing must download the smoke inputs to its ignored verification directory")
}
