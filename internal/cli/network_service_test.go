package cli

import (
	"context"
	"encoding/base64"
	"encoding/binary"
	"encoding/xml"
	"errors"
	"io"
	"os"
	"path/filepath"
	"reflect"
	"runtime"
	"strings"
	"testing"
	"time"
	"unicode/utf16"
)

func decodeServiceScript(t *testing.T, value string) string {
	t.Helper()
	data, err := base64.StdEncoding.DecodeString(value)
	if err != nil {
		t.Fatal(err)
	}
	if len(data)%2 != 0 {
		t.Fatal("invalid UTF-16 command")
	}
	units := make([]uint16, len(data)/2)
	for index := range units {
		units[index] = binary.LittleEndian.Uint16(data[index*2:])
	}
	return string(utf16.Decode(units))
}
func TestUserServiceDefinitionsProtectSessionLifetimeAndPaths(t *testing.T) {
	executable := "/apps/my agent'$%/agentpack"
	home := "/data/雪 & quote' $%"
	linux, err := makeNetworkServicePlan("linux", "install", executable, home, "/config", "/home/user", "123")
	if err != nil {
		t.Fatal(err)
	}
	for _, fragment := range []string{"KillMode=process", "service run", `"AGENTPACK_HOME=/data/雪 & quote' $%%"`, `ExecStart=:"/apps/my agent'$%%/agentpack"`, "WantedBy=default.target"} {
		if !strings.Contains(linux.content, fragment) {
			t.Fatalf("missing %q in %s", fragment, linux.content)
		}
	}
	mac, err := makeNetworkServicePlan("darwin", "install", executable, home, "/config", "/home/user", "123")
	if err != nil {
		t.Fatal(err)
	}
	decoder := xml.NewDecoder(strings.NewReader(mac.content))
	for {
		_, err := decoder.Token()
		if err == io.EOF {
			break
		}
		if err != nil {
			t.Fatal(err)
		}
	}
	for _, fragment := range []string{"<key>AbandonProcessGroup</key><true/>", "<key>SuccessfulExit</key><false/>", "<string>service</string><string>run</string>", "雪 &amp; quote&#39; $%"} {
		if !strings.Contains(mac.content, fragment) {
			t.Fatalf("missing %q", fragment)
		}
	}
	windows, err := makeNetworkServicePlan("windows", "install", executable, home, "/config", "/home/user", "123")
	if err != nil {
		t.Fatal(err)
	}
	script := decodeServiceScript(t, windows.commands[0][4])
	for _, fragment := range []string{"-LogonType Interactive -RunLevel Limited", "-AtLogOn", "-RepetitionInterval", "-EncodedCommand", "$user.User.Value"} {
		if !strings.Contains(script, fragment) {
			t.Fatalf("missing %q", fragment)
		}
	}
	prefix := "-EncodedCommand "
	start := strings.Index(script, prefix) + len(prefix)
	end := strings.Index(script[start:], "'") + start
	bootstrap := decodeServiceScript(t, script[start:end])
	if !strings.Contains(bootstrap, "Invoke-CimMethod -ClassName Win32_Process") || !strings.Contains(bootstrap, "EnvironmentVariables = $environment") || !strings.Contains(bootstrap, "CreateFlags = [uint32]1024") || !strings.Contains(bootstrap, "ShowWindow = [uint16]0") {
		t.Fatal("gateway would inherit scheduled task job")
	}
	start = strings.Index(bootstrap, prefix) + len(prefix)
	end = strings.Index(bootstrap[start:], "'") + start
	launch := decodeServiceScript(t, bootstrap[start:end])
	for _, fragment := range []string{"$env:AGENTPACK_HOME = '/data/雪 & quote'' $%'", "& '/apps/my agent''$%/agentpack' service run", "gateway status *> $null"} {
		if !strings.Contains(launch, fragment) {
			t.Fatalf("missing %q in %s", fragment, launch)
		}
	}
	if strings.Contains(launch, "ErrorActionPreference") {
		t.Fatal("a stopped gateway's status error would end the launch before service run")
	}
}
func TestServiceLifecycleCommandsAndInvalidPaths(t *testing.T) {
	for _, platform := range []string{"linux", "darwin", "windows"} {
		for _, action := range []string{"install", "start", "stop", "status", "uninstall"} {
			plan, err := makeNetworkServicePlan(platform, action, "/bin/agentpack", "/data", "/config", "/home", "42")
			if err != nil {
				t.Fatal(platform, action, err)
			}
			if action != "install" && action != "start" && plan.content != "" {
				t.Fatal("unexpected definition rewrite")
			}
			if platform == "windows" && action == "stop" {
				script := decodeServiceScript(t, plan.commands[0][4])
				if strings.Contains(script, "Stop-ScheduledTask") || !strings.Contains(script, "Disable-ScheduledTask") {
					t.Fatal("task stop would terminate live workers")
				}
			}
			if platform == "windows" && action == "uninstall" {
				script := decodeServiceScript(t, plan.commands[0][4])
				if !strings.Contains(script, "if (Get-ScheduledTask -TaskName $name -ErrorAction SilentlyContinue) { Unregister-ScheduledTask -TaskName $name -Confirm:$false }") {
					t.Fatal("task uninstall should succeed when the task is already absent")
				}
			}
		}
	}
	for _, platform := range []string{"linux", "darwin", "windows"} {
		install, err := makeNetworkServicePlan(platform, "install", "/bin/agentpack", "/data", "/config", "/home", "42")
		if err != nil {
			t.Fatal(platform, "install", err)
		}
		start, err := makeNetworkServicePlan(platform, "start", "/bin/agentpack", "/data", "/config", "/home", "42")
		if err != nil {
			t.Fatal(platform, "start", err)
		}
		if start.content != install.content || !reflect.DeepEqual(start.commands, install.commands) {
			t.Fatalf("%s start should create/refresh and start the service; got %+v, want %+v", platform, start, install)
		}
		if platform == "windows" && !strings.Contains(decodeServiceScript(t, start.commands[0][4]), "$ProgressPreference = 'SilentlyContinue'") {
			t.Fatal("Windows service commands should suppress PowerShell progress output")
		}
	}
	for _, path := range []string{"/bad\npath", "/bad\rpath", "/bad\x00path"} {
		if _, err := makeNetworkServicePlan("linux", "install", path, "/data", "/config", "/home", "42"); err == nil {
			t.Fatal("control-character path accepted")
		}
	}
	if _, err := makeNetworkServicePlan("other", "install", "/bin/agentpack", "/data", "/config", "/home", "42"); err == nil {
		t.Fatal("unknown platform accepted")
	}
}

func TestMergePathKeepsFirstOccurrence(t *testing.T) {
	sep := string(os.PathListSeparator)
	inherited := strings.Join([]string{"/a", "/b"}, sep)
	got := inherited
	for range 8 { // a gateway restarted eight times
		got = mergePath(strings.Join([]string{"/login", "/a", "/b"}, sep), got)
	}
	if want := strings.Join([]string{"/login", "/a", "/b"}, sep); got != want {
		t.Fatalf("PATH = %q, want %q", got, want)
	}
}

func TestLoginShellPathSkipsProfileOutput(t *testing.T) {
	if runtime.GOOS == "windows" {
		t.Skip("Windows services have no login shell")
	}
	shell := filepath.Join(t.TempDir(), "shell")
	if err := os.WriteFile(shell, []byte("#!/bin/sh\necho welcome from my profile\nexec /bin/sh -c \"$3\"\n"), 0o755); err != nil {
		t.Fatal(err)
	}
	t.Setenv("PATH", "/custom/bin:/usr/bin:/bin")
	if got := loginShellPath(context.Background(), shell); got != "/custom/bin:/usr/bin:/bin" {
		t.Fatalf("PATH = %q", got)
	}
	for _, missing := range []string{"", filepath.Join(t.TempDir(), "missing")} {
		if got := loginShellPath(context.Background(), missing); got != "" {
			t.Fatalf("shell %q gave PATH %q", missing, got)
		}
	}
}

func TestRetryRidesOutLaunchdTearingTheJobDown(t *testing.T) {
	calls := 0
	err := retry(t.Context(), 5, time.Millisecond, func() error {
		if calls++; calls < 3 {
			return errors.New("Bootstrap failed: 37: Operation already in progress")
		}
		return nil
	})
	if err != nil || calls != 3 {
		t.Fatalf("calls %d, err %v", calls, err)
	}
	calls = 0
	if err := retry(t.Context(), 2, time.Millisecond, func() error { calls++; return errors.New("still failing") }); err == nil || calls != 2 {
		t.Fatalf("calls %d, err %v", calls, err)
	}
}
