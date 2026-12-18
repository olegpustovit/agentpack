package integration_test

import (
	"archive/tar"
	"archive/zip"
	"compress/gzip"
	"crypto/sha256"
	"fmt"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strings"
	"testing"
)

const installerFixtureVersion = "9.8.7"

// The same installer cases can exercise a qualified archive served over loopback.
func installerRelease(t *testing.T) (root, version string) {
	t.Helper()
	if root := os.Getenv("AGENTPACK_RUST_RELEASE_DIR"); root != "" {
		version := os.Getenv("AGENTPACK_RUST_RELEASE_VERSION")
		if version == "" {
			t.Fatal("AGENTPACK_RUST_RELEASE_VERSION is required with AGENTPACK_RUST_RELEASE_DIR")
		}
		return root, version
	}
	root = t.TempDir()
	writeInstallerFixture(t, root)
	return root, installerFixtureVersion
}

func checkInstallerExecutable(t *testing.T, path, version string) {
	t.Helper()
	if os.Getenv("AGENTPACK_RUST_RELEASE_DIR") != "" {
		command := exec.CommandContext(t.Context(), path, "--version")
		if output, err := command.CombinedOutput(); err != nil || string(output) != "agentpack "+version+"\n" {
			t.Fatalf("installed executable: %q, %v", output, err)
		}
		return
	}
	if contents, err := os.ReadFile(path); err != nil || string(contents) != installerFixtureBinary() {
		t.Fatalf("installed executable: %q, %v", contents, err)
	}
}

func TestReleaseInstallerDefaultsToRenderedVersion(t *testing.T) {
	_, source, _, _ := runtime.Caller(0)
	repositoryRoot := filepath.Dir(filepath.Dir(source))
	if runtime.GOOS == "windows" {
		t.Skip("release installer renderer runs on the Linux release runner")
	}
	releaseRoot, version := installerRelease(t)
	outputDir := t.TempDir()
	render := exec.Command("sh", filepath.Join(repositoryRoot, "scripts", "render-installers.sh"), version, outputDir)
	if output, err := render.CombinedOutput(); err != nil {
		t.Fatalf("render installers: %v\n%s", err, output)
	}
	for _, name := range []string{"agentpack-installer.sh", "agentpack-installer.ps1"} {
		contents, err := os.ReadFile(filepath.Join(outputDir, name))
		if err != nil {
			t.Fatal(err)
		}
		if strings.Contains(string(contents), "@AGENTPACK_VERSION@") || !strings.Contains(string(contents), version) {
			t.Errorf("%s does not contain the rendered release version", name)
		}
	}

	server := httptest.NewServer(http.FileServer(http.Dir(releaseRoot)))
	defer server.Close()
	installDir := filepath.Join(t.TempDir(), "bin")
	command := exec.Command("sh", filepath.Join(outputDir, "agentpack-installer.sh"))
	command.Env = installerEnvironment(
		"AGENTPACK_VERSION=",
		"AGENTPACK_DOWNLOAD_URL="+server.URL,
		"AGENTPACK_INSTALL_DIR="+installDir,
	)
	if output, err := command.CombinedOutput(); err != nil {
		t.Fatalf("rendered installer failed without a version override: %v\n%s", err, output)
	}
	checkInstallerExecutable(t, filepath.Join(installDir, "ap"), version)
}

func TestReleaseInstallerDownloadsVerifiesAndInstalls(t *testing.T) {
	releaseRoot, version := installerRelease(t)
	server := httptest.NewServer(http.FileServer(http.Dir(releaseRoot)))
	defer server.Close()

	installDir := filepath.Join(t.TempDir(), "bin")
	aliasName := "agentpack"
	if runtime.GOOS == "windows" {
		aliasName += ".exe"
	}
	if err := os.MkdirAll(installDir, 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(installDir, aliasName), []byte("old service binary"), 0o755); err != nil {
		t.Fatal(err)
	}
	for attempt := range 2 {
		command := installerCommand(t)
		command.Env = installerEnvironment(
			"AGENTPACK_VERSION="+version,
			"AGENTPACK_DOWNLOAD_URL="+server.URL,
			"AGENTPACK_INSTALL_DIR="+installDir,
		)
		if output, err := command.CombinedOutput(); err != nil {
			t.Fatalf("installer attempt %d failed: %v\n%s", attempt+1, err, output)
		}
	}
	pointer, err := os.ReadFile(filepath.Join(installDir, "ui.current"))
	uiHash := strings.TrimSpace(string(pointer))
	if err != nil || len(uiHash) != 64 {
		t.Fatalf("installed UI pointer = %q, err %v", pointer, err)
	}
	if os.Getenv("AGENTPACK_RUST_RELEASE_DIR") == "" && uiHash != strings.Repeat("a", 64) {
		t.Fatalf("installed fixture UI pointer = %q", uiHash)
	}
	if _, err := os.Stat(filepath.Join(installDir, "ui", uiHash, "index.html")); err != nil {
		t.Fatal(err)
	}
	binaryName := "ap"
	if runtime.GOOS == "windows" {
		binaryName += ".exe"
	}
	checkInstallerExecutable(t, filepath.Join(installDir, binaryName), version)
	checkInstallerExecutable(t, filepath.Join(installDir, aliasName), version)
}

func TestReleaseInstallerRejectsCorruptPMBeforeInstalling(t *testing.T) {
	releaseRoot := t.TempDir()
	writeInstallerFixture(t, releaseRoot, true)
	server := httptest.NewServer(http.FileServer(http.Dir(releaseRoot)))
	defer server.Close()
	installDir := filepath.Join(t.TempDir(), "bin")
	command := installerCommand(t)
	command.Env = installerEnvironment(
		"AGENTPACK_VERSION="+installerFixtureVersion,
		"AGENTPACK_DOWNLOAD_URL="+server.URL,
		"AGENTPACK_INSTALL_DIR="+installDir,
	)
	output, err := command.CombinedOutput()
	if err == nil || !strings.Contains(string(output), "checksum mismatch for agentpack-libs/") {
		t.Fatalf("expected PM checksum rejection: %v\n%s", err, output)
	}
	if _, err := os.Stat(installDir); !os.IsNotExist(err) {
		t.Fatalf("installer touched destination: %v", err)
	}
}

func TestReleaseInstallerDefaultsToLocalBinWithoutModifyingShellEnvironment(t *testing.T) {
	if runtime.GOOS == "windows" {
		t.Skip("POSIX shell profile regression test")
	}

	releaseRoot, version := installerRelease(t)
	server := httptest.NewServer(http.FileServer(http.Dir(releaseRoot)))
	defer server.Close()

	home := t.TempDir()
	profiles := []string{".profile", ".bashrc", ".zshrc"}
	for _, profile := range profiles {
		if err := os.WriteFile(filepath.Join(home, profile), []byte("untouched\n"), 0o644); err != nil {
			t.Fatal(err)
		}
	}

	command := installerCommand(t)
	command.Env = installerEnvironment(
		"AGENTPACK_VERSION="+version,
		"AGENTPACK_DOWNLOAD_URL="+server.URL,
		"AGENTPACK_INSTALL_DIR=",
		"HOME="+home,
		"SHELL=/bin/bash",
	)
	if output, err := command.CombinedOutput(); err != nil {
		t.Fatalf("installer failed: %v\n%s", err, output)
	}
	if _, err := os.Stat(filepath.Join(home, ".local", "bin", "ap")); err != nil {
		t.Fatalf("agentpack was not installed in $HOME/.local/bin: %v", err)
	}
	for _, profile := range profiles {
		contents, err := os.ReadFile(filepath.Join(home, profile))
		if err != nil {
			t.Fatal(err)
		}
		if string(contents) != "untouched\n" {
			t.Errorf("%s was modified: %q", profile, contents)
		}
	}
}

func TestReleaseInstallersContainNoEnvironmentMutation(t *testing.T) {
	_, source, _, _ := runtime.Caller(0)
	repositoryRoot := filepath.Dir(filepath.Dir(source))
	for _, relative := range []string{
		"scripts/agentpack-installer.sh",
		"scripts/agentpack-installer.ps1",
	} {
		contents, err := os.ReadFile(filepath.Join(repositoryRoot, filepath.FromSlash(relative)))
		if err != nil {
			t.Fatal(err)
		}
		installer := string(contents)
		for _, forbidden := range []string{
			".bashrc",
			".zshrc",
			"SetEnvironmentVariable('Path'",
			"AGENTPACK_NO_MODIFY_PATH",
			"AGENTPACK_UNMANAGED_INSTALL",
			"CARGO_HOME",
		} {
			if strings.Contains(installer, forbidden) {
				t.Errorf("%s contains forbidden environment mutation %q", relative, forbidden)
			}
		}
		if !strings.Contains(installer, ".local") || !strings.Contains(installer, "bin") {
			t.Errorf("%s does not default to the user .local/bin directory", relative)
		}
	}
}

func TestReleaseInstallerRejectsChecksumMismatch(t *testing.T) {
	releaseRoot := t.TempDir()
	archiveName := writeInstallerFixture(t, releaseRoot)
	if err := os.WriteFile(filepath.Join(releaseRoot, archiveName), []byte("tampered"), 0o644); err != nil {
		t.Fatal(err)
	}
	server := httptest.NewServer(http.FileServer(http.Dir(releaseRoot)))
	defer server.Close()

	command := installerCommand(t)
	command.Env = installerEnvironment(
		"AGENTPACK_VERSION="+installerFixtureVersion,
		"AGENTPACK_DOWNLOAD_URL="+server.URL,
		"AGENTPACK_INSTALL_DIR="+filepath.Join(t.TempDir(), "bin"),
	)
	if output, err := command.CombinedOutput(); err == nil {
		t.Fatalf("installer accepted a bad checksum:\n%s", output)
	}
}

func installerCommand(t *testing.T) *exec.Cmd {
	t.Helper()
	_, source, _, _ := runtime.Caller(0)
	repositoryRoot := filepath.Dir(filepath.Dir(source))
	if runtime.GOOS == "windows" {
		powerShell, err := exec.LookPath("pwsh")
		if err != nil {
			t.Skip("PowerShell Core unavailable")
		}
		return exec.Command(powerShell, "-NoLogo", "-NoProfile", "-File", filepath.Join(repositoryRoot, "scripts", "agentpack-installer.ps1"))
	}
	shell, err := exec.LookPath("sh")
	if err != nil {
		t.Skip("POSIX shell unavailable")
	}
	return exec.Command(shell, filepath.Join(repositoryRoot, "scripts", "agentpack-installer.sh"))
}

func installerEnvironment(overrides ...string) []string {
	overridden := make(map[string]struct{}, len(overrides))
	for _, override := range overrides {
		name, _, _ := strings.Cut(override, "=")
		overridden[name] = struct{}{}
	}
	environment := make([]string, 0, len(os.Environ())+len(overrides))
	for _, entry := range os.Environ() {
		name, _, _ := strings.Cut(entry, "=")
		if _, exists := overridden[name]; !exists {
			environment = append(environment, entry)
		}
	}
	return append(environment, overrides...)
}

func writeInstallerFixture(t *testing.T, root string, corruptPM ...bool) string {
	t.Helper()
	archiveName := installerArchiveName()
	archivePath := filepath.Join(root, archiveName)
	file, err := os.Create(archivePath)
	if err != nil {
		t.Fatal(err)
	}
	binary, library := "ap", "libap_pm.so"
	if runtime.GOOS == "darwin" {
		library = "libap_pm.dylib"
	} else if runtime.GOOS == "windows" {
		binary, library = "ap.exe", "libap_pm.dll"
	}
	pm := "native PM fixture"
	uiHash := strings.Repeat("a", 64)
	manifest := fmt.Sprintf(`{
  "abi_major": 1,
  "libraries": [{
    "name": "pm",
    "version": "0.1.0",
    "sha256": {
      "%s/%s": "%x"
    }
  }]
}
`, runtime.GOOS, runtime.GOARCH, sha256.Sum256([]byte(pm)))
	if len(corruptPM) > 0 && corruptPM[0] {
		pm += "tampered"
	}
	entries := map[string]string{
		binary:                               installerFixtureBinary(),
		"agentpack-libs/pm/0.1.0/" + library: pm,
		"release-manifest.json":              manifest,
		"ui.current":                         uiHash + "\n",
		"ui/" + uiHash + "/index.html":       "<html>Agentpack</html>",
	}
	if runtime.GOOS == "windows" {
		writer := zip.NewWriter(file)
		for name, body := range entries {
			entry, err := writer.Create(name)
			if err != nil {
				t.Fatal(err)
			}
			if _, err := io.WriteString(entry, body); err != nil {
				t.Fatal(err)
			}
		}
		if err := writer.Close(); err != nil {
			t.Fatal(err)
		}
	} else {
		gzipWriter := gzip.NewWriter(file)
		tarWriter := tar.NewWriter(gzipWriter)
		for name, body := range entries {
			if err := tarWriter.WriteHeader(&tar.Header{Name: name, Mode: 0o755, Size: int64(len(body))}); err != nil {
				t.Fatal(err)
			}
			if _, err := io.WriteString(tarWriter, body); err != nil {
				t.Fatal(err)
			}
		}
		if err := tarWriter.Close(); err != nil {
			t.Fatal(err)
		}
		if err := gzipWriter.Close(); err != nil {
			t.Fatal(err)
		}
	}
	if err := file.Close(); err != nil {
		t.Fatal(err)
	}
	data, err := os.ReadFile(archivePath)
	if err != nil {
		t.Fatal(err)
	}
	digest := sha256.Sum256(data)
	if err := os.WriteFile(filepath.Join(root, "checksums.txt"), []byte(fmt.Sprintf("%x  %s\n", digest, archiveName)), 0o644); err != nil {
		t.Fatal(err)
	}
	return archiveName
}

func installerArchiveName() string {
	osName := runtime.GOOS
	arch := runtime.GOARCH
	if arch == "x86_64" {
		arch = "amd64"
	}
	if arch == "aarch64" {
		arch = "arm64"
	}
	if osName == "windows" {
		arch = "amd64"
		return fmt.Sprintf("agentpack_%s_windows_%s.zip", installerFixtureVersion, arch)
	}
	return fmt.Sprintf("agentpack_%s_%s_%s.tar.gz", installerFixtureVersion, osName, arch)
}

func installerFixtureBinary() string {
	return "agentpack installer fixture\n"
}
