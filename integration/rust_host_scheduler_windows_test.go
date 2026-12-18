package integration

import (
	"bytes"
	"context"
	"encoding/base64"
	"encoding/binary"
	"encoding/json"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
	"time"
	"unicode/utf16"

	"github.com/olegpustovit/agentpack/internal/gateway"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/state"
)

const schedulerFixture = "AGENTPACK_TEST_SCHEDULER_SCRIPT"

func init() {
	script := os.Getenv(schedulerFixture)
	if script == "" || !strings.EqualFold(filepath.Base(os.Args[0]), "powershell.exe") {
		return
	}
	if len(os.Args) != 5 || os.Args[1] != "-NoProfile" || os.Args[2] != "-NonInteractive" {
		fmt.Fprintln(os.Stderr, "unexpected scheduler invocation")
		os.Exit(2)
	}
	if os.Args[3] == "-Command" && os.Args[4] == "if ((Get-Service Schedule).Status -ne 'Running') { exit 1 }" {
		if os.Getenv("AGENTPACK_TEST_SCHEDULER_OFFLINE") == "1" {
			os.Exit(1)
		}
		os.Exit(0)
	}
	if os.Args[3] != "-EncodedCommand" || os.Getenv("AGENTPACK_TEST_SCHEDULER_OFFLINE") == "1" {
		fmt.Fprintln(os.Stderr, "unexpected scheduler action")
		os.Exit(2)
	}
	ps := filepath.Join(os.Getenv("SystemRoot"), "System32", "WindowsPowerShell", "v1.0", "powershell.exe")
	cmd := exec.Command(ps, "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File", script, os.Args[4])
	cmd.Stdin, cmd.Stdout, cmd.Stderr = os.Stdin, os.Stdout, os.Stderr
	if err := cmd.Run(); err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
	os.Exit(0)
}

func fakeTaskScheduler(t *testing.T, root string) {
	t.Helper()
	binary, err := os.Executable()
	if err != nil {
		t.Fatal(err)
	}
	fake := filepath.Join(root, "powershell.exe")
	copyParityFile(t, binary, fake, 0700)
	script := filepath.Join(root, "scheduler.ps1")
	if err := os.WriteFile(script, []byte(fakeSchedulerScript), 0600); err != nil {
		t.Fatal(err)
	}
	t.Setenv(schedulerFixture, script)
	t.Setenv("PATH", root+string(os.PathListSeparator)+os.Getenv("PATH"))
	resolved, err := exec.LookPath("powershell.exe")
	if err != nil || !strings.EqualFold(fake, resolved) {
		t.Fatalf("failed to isolate PowerShell from the installed scheduler: %q, %v", resolved, err)
	}
}

const fakeSchedulerScript = `param([string]$encoded, [switch]$Setup)
$ErrorActionPreference = 'Stop'
Import-Module Microsoft.PowerShell.Management, Microsoft.PowerShell.Utility
$PSModuleAutoLoadingPreference = 'None'
$definition = Join-Path $PSScriptRoot 'task.json'
$calls = Join-Path $PSScriptRoot 'calls'
$ps = Join-Path $PSHOME 'powershell.exe'
function Get-ScheduledTask {
    [CmdletBinding()]param([string]$TaskName, [string]$TaskPath)
    if (Test-Path -LiteralPath $definition) {
        $value = Get-Content -Raw -LiteralPath $definition | ConvertFrom-Json
        if ((!$TaskName -or $value.TaskName -eq $TaskName) -and (!$TaskPath -or $value.TaskPath -eq $TaskPath)) { $value }
    }
}
function New-ScheduledTaskAction {
    param([string]$Execute, [string]$Argument)
    [pscustomobject]@{Execute = $Execute; Arguments = $Argument}
}
function New-ScheduledTaskTrigger {
    param([switch]$AtLogOn, [string]$User, [switch]$Once, [datetime]$At, [timespan]$RepetitionInterval)
    if ($AtLogOn -and $User) { 'logon'; return }
    if ($Once -and $At -and $RepetitionInterval.TotalMinutes -eq 1) { 'retry'; return }
    throw 'unexpected trigger'
}
function New-ScheduledTaskPrincipal {
    param([string]$UserId, [string]$LogonType, [string]$RunLevel)
    if (!$UserId -or $LogonType -ne 'Interactive' -or $RunLevel -ne 'Limited') { throw 'unexpected principal' }
    'interactive limited'
}
function New-ScheduledTaskSettingsSet {
    param([string]$MultipleInstances, [switch]$StartWhenAvailable, [switch]$AllowStartIfOnBatteries,
          [switch]$DontStopIfGoingOnBatteries, [timespan]$ExecutionTimeLimit)
    if ($MultipleInstances -ne 'IgnoreNew' -or !$StartWhenAvailable -or !$AllowStartIfOnBatteries -or
        !$DontStopIfGoingOnBatteries -or $ExecutionTimeLimit.TotalMinutes -ne 1) { throw 'unexpected settings' }
    'settings'
}
function Register-ScheduledTask {
    param([string]$TaskName, [string]$TaskPath = '\', $Action, [string[]]$Trigger, $Principal, $Settings, [switch]$Force)
    $sid = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
    if ($TaskName -ne "Agentpack Gateway-$sid" -or $TaskPath -ne '\' -or $Principal -ne 'interactive limited' -or
        ($Trigger -join ',') -ne 'logon,retry' -or $Settings -ne 'settings' -or !$Force) { throw 'unexpected task registration' }
    @{TaskName=$TaskName; TaskPath=$TaskPath; Actions=@($Action); Enabled=$true} | ConvertTo-Json -Compress |
        Set-Content -LiteralPath $definition -Encoding UTF8
    Add-Content -LiteralPath $calls -Value 'register'
}
function Start-ScheduledTask {
    param([string]$TaskName, [string]$TaskPath = '\')
    $current = Get-ScheduledTask -TaskName $TaskName -TaskPath $TaskPath
    if (!$current.Enabled -or $current.Actions[0].Arguments -notmatch ' -EncodedCommand ([A-Za-z0-9+/=]+)$') { throw 'missing launcher' }
    Add-Content -LiteralPath $calls -Value 'start'
    & ([scriptblock]::Create([Text.Encoding]::Unicode.GetString([Convert]::FromBase64String($Matches[1]))))
}
function New-CimInstance {
    param([string]$ClassName, [switch]$ClientOnly, $Property)
    if ($ClassName -ne 'Win32_ProcessStartup' -or !$ClientOnly -or
        $Property.CreateFlags -ne 1024 -or $Property.ShowWindow -ne 0) { throw 'unexpected launcher options' }
    $Property
}
function Invoke-CimMethod {
    param([string]$ClassName, [string]$MethodName, $Arguments)
    if ($ClassName -ne 'Win32_Process' -or $MethodName -ne 'Create' -or
        $Arguments.CommandLine -notmatch ' -EncodedCommand ([A-Za-z0-9+/=]+)$') { throw 'unexpected launcher' }
    $launch = $Matches[1]
    Add-Content -LiteralPath $calls -Value 'launch'
    if ($env:AGENTPACK_TEST_SCHEDULER_BINARY) {
        $program = [Text.Encoding]::Unicode.GetString([Convert]::FromBase64String($launch))
        $line = $program.Split([char]10) | Where-Object { $_.StartsWith('$binary = ') }
        $parts = ([string]$line).Split([char]39)
        if ($parts.Length -ne 3) { throw 'missing launcher binary' }
        $binary = [Text.Encoding]::Unicode.GetString([Convert]::FromBase64String($parts[1]))
        if ($binary -cne $env:AGENTPACK_TEST_SCHEDULER_BINARY) { throw 'unexpected launcher binary' }
        Start-Process -FilePath $binary -ArgumentList 'service', 'run' -WindowStyle Hidden -RedirectStandardOutput (Join-Path $PSScriptRoot 'service.stdout') -RedirectStandardError (Join-Path $PSScriptRoot 'service.stderr')
    } else {
        Start-Process -FilePath $ps -ArgumentList "-NoProfile -NonInteractive -EncodedCommand $launch" -WindowStyle Hidden
    }
    @{ ReturnValue = 0 }
}
function Disable-ScheduledTask {
    param([string]$TaskName, [string]$TaskPath = '\')
    $current = Get-ScheduledTask -TaskName $TaskName -TaskPath $TaskPath
    if (!$current) { throw 'missing task' }
    $current.Enabled = $false
    $current | ConvertTo-Json -Compress | Set-Content -LiteralPath $definition -Encoding UTF8
    Add-Content -LiteralPath $calls -Value 'disable'
}
function Unregister-ScheduledTask {
    param([string]$TaskName, [string]$TaskPath = '\', [switch]$Confirm)
    if (!(Get-ScheduledTask -TaskName $TaskName -TaskPath $TaskPath)) { throw 'missing task' }
    Remove-Item -LiteralPath $definition
    Add-Content -LiteralPath $calls -Value 'unregister'
}
if (!$Setup) { & ([scriptblock]::Create([Text.Encoding]::Unicode.GetString([Convert]::FromBase64String($encoded)))) }
`

func recordSchedulerTask(t *testing.T, name string, data []byte, home, binaryPath string) {
	t.Helper()
	if goParityFixtureDir(t) == "" {
		return
	}
	decode := func(encoded string) string {
		decoded, err := base64.StdEncoding.DecodeString(encoded)
		if err != nil || len(decoded)%2 != 0 {
			t.Fatalf("decode scheduler command: %v", err)
		}
		words := make([]uint16, len(decoded)/2)
		for i := range words {
			words[i] = binary.LittleEndian.Uint16(decoded[2*i:])
		}
		return string(utf16.Decode(words))
	}
	var task struct {
		TaskName string
		TaskPath string
		Enabled  bool
		Actions  []struct{ Execute, Arguments string }
	}
	if err := json.Unmarshal(bytes.TrimPrefix(data, []byte("\ufeff")), &task); err != nil || len(task.Actions) != 1 || !strings.HasPrefix(task.TaskName, "Agentpack Gateway-S-") {
		t.Fatalf("unexpected registered task: %v", err)
	}
	action := task.Actions[0]
	prefix, encoded, ok := strings.Cut(action.Arguments, " -EncodedCommand ")
	if !ok || !strings.EqualFold(filepath.Base(action.Execute), "powershell.exe") {
		t.Fatal("unexpected scheduler task action")
	}
	bootstrap := decode(encoded)
	_, launch, ok := strings.Cut(bootstrap, " -EncodedCommand ")
	if !ok {
		t.Fatal("scheduler bootstrap has no nested launcher")
	}
	launch, _, ok = strings.Cut(launch, "'")
	if !ok {
		t.Fatal("scheduler bootstrap has no quoted launcher")
	}
	launcher := decode(launch)
	for _, binding := range []struct{ value, symbol string }{
		{filepath.Join(home, "network", "gateway-service.log"), "$LOG"},
		{binaryPath, "$BINARY"}, {home, "$HOME"},
	} {
		words := utf16.Encode([]rune(binding.value))
		encoded := make([]byte, len(words)*2)
		for i, word := range words {
			binary.LittleEndian.PutUint16(encoded[i*2:], word)
		}
		launcher = strings.NewReplacer(
			strings.ReplaceAll(binding.value, "'", "''"), binding.symbol,
			base64.StdEncoding.EncodeToString(encoded), binding.symbol+"_UTF16",
		).Replace(launcher)
		if !strings.Contains(launcher, binding.symbol) {
			t.Fatalf("launcher is missing %s", binding.symbol)
		}
	}
	recordGoParity(t, name+".json", []map[string]any{{
		"path": task.TaskPath, "enabled": task.Enabled, "argument_prefix": prefix,
		"bootstrap": strings.Replace(bootstrap, launch, "$LAUNCH_UTF16", 1), "launcher": launcher,
	}})
}

func TestRustGatewayTaskSchedulerGoParity(t *testing.T) {
	host := rustHost(t)
	library := os.Getenv("AGENTPACK_RUST_DB")
	if library == "" {
		t.Skip("set AGENTPACK_RUST_DB to the real DB dylib")
	}
	root := t.TempDir()
	fakeTaskScheduler(t, root)
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	t.Setenv("AGENTPACK_PUBLIC_URL", "")
	t.Setenv("AGENTPACK_TEST_SCHEDULER_OFFLINE", "")
	bundle := filepath.Join(root, "Agent & 雪")
	if err := os.Mkdir(bundle, 0700); err != nil {
		t.Fatal(err)
	}
	rust := installBrowserParity(t, bundle, host, library)
	goBinary := os.Getenv("AGENTPACK_GO_ENTRYPOINT")
	if goBinary == "" {
		goBinary = filepath.Join(bundle, "agentpack-go.exe")
		build := exec.CommandContext(t.Context(), "go", "build", "-tags", "agentpack_integration", "-o", goBinary, "./cmd/agentpack")
		build.Dir = ".."
		if out, err := build.CombinedOutput(); err != nil {
			t.Fatalf("build Go entrypoint: %v %s", err, out)
		}
	}
	home := filepath.Join(root, "home & Snow's 雪")
	t.Setenv("AGENTPACK_HOME", home)
	store, err := state.Open(home)
	if err != nil {
		t.Fatal(err)
	}
	if err := store.BindNode(t.Context(), "scheduler-fixture"); err != nil {
		_ = store.Close()
		t.Fatal(err)
	}
	if err := store.Close(); err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() {
		if _, err := network.LoadNode(home); err == nil {
			ctx, cancel := context.WithTimeout(context.Background(), 6*time.Second)
			defer cancel()
			if err := gateway.StopGateway(ctx, home); err != nil {
				t.Errorf("stop scratch gateway: %v", err)
			}
		}
	})

	var replay []map[string]string
	run := func(binary, action, wantError string) string {
		t.Helper()
		ctx, cancel := context.WithTimeout(t.Context(), 45*time.Second)
		defer cancel()
		cmd := exec.CommandContext(ctx, binary, "gateway", action)
		cmd.WaitDelay = 2 * time.Second
		out, err := cmd.CombinedOutput()
		if wantError == "" && err != nil || wantError != "" && (err == nil || !strings.Contains(strings.ToLower(string(out)), strings.ToLower(wantError))) {
			log, _ := os.ReadFile(filepath.Join(home, "network", "gateway-service.log"))
			t.Fatalf("gateway %s (%s): %v %s (gateway log %s)", action, filepath.Base(binary), err, out, log)
		}
		if goParityFixtureDir(t) != "" {
			engine := "rust"
			if binary == goBinary {
				engine = "go"
			}
			step := map[string]string{"engine": engine, "action": action, "error": wantError}
			if wantError == "" {
				step["output"] = string(out)
				if origin, err := gateway.GatewayURL(home); err == nil {
					step["output"] = strings.ReplaceAll(step["output"], origin, "$ORIGIN")
				}
			}
			replay = append(replay, step)
		}
		return string(out)
	}
	assertStarted := func(out string) {
		t.Helper()
		origin, err := gateway.GatewayURL(home)
		if err != nil || !strings.Contains(out, "Gateway starts at login") || !strings.Contains(out, "UNCLAIMED: open "+origin+" now") {
			t.Fatalf("scheduled startup: %v %q", err, out)
		}
	}
	definition := filepath.Join(root, "task.json")
	read := func(path string) []byte {
		t.Helper()
		data, err := os.ReadFile(path)
		if err != nil {
			t.Fatal(err)
		}
		return data
	}
	missing := func(path string) {
		t.Helper()
		if _, err := os.Stat(path); !os.IsNotExist(err) {
			t.Fatalf("expected %s to be absent: %v", path, err)
		}
	}
	t.Setenv("AGENTPACK_TEST_SCHEDULER_OFFLINE", "1")
	run(rust, "install", "Windows Task Scheduler unavailable")
	missing(definition)
	t.Setenv("AGENTPACK_TEST_SCHEDULER_OFFLINE", "")
	assertStarted(run(goBinary, "install", ""))
	recordSchedulerTask(t, "go-installed", read(definition), home, goBinary)
	run(rust, "stop", "")
	recordSchedulerTask(t, "go-stopped", read(definition), home, goBinary)
	missing(filepath.Join(home, "network", "node.json"))
	assertStarted(run(rust, "install", ""))

	before := read(definition)
	recordSchedulerTask(t, "rust-installed", before, home, rust)
	foreign := filepath.Join(root, "other home")
	t.Setenv("AGENTPACK_HOME", foreign)
	run(rust, "uninstall", "different or unverifiable home")
	missing(foreign)
	if !bytes.Equal(before, read(definition)) {
		t.Fatal("foreign uninstall modified the registered task")
	}
	t.Setenv("AGENTPACK_HOME", home)
	unknown := bytes.Replace(before, []byte("-EncodedCommand"), []byte("-Command"), 1)
	if bytes.Equal(unknown, before) {
		t.Fatal("fixture did not find the task invocation to replace")
	}
	if err := os.WriteFile(definition, unknown, 0600); err != nil {
		t.Fatal(err)
	}
	run(rust, "uninstall", "different or unverifiable home")
	if !bytes.Equal(unknown, read(definition)) {
		t.Fatal("uninstall modified the unrecognized task")
	}
	if err := os.WriteFile(definition, before, 0600); err != nil {
		t.Fatal(err)
	}
	if _, err := gateway.NodeRequest(t.Context(), home, "GET", "/healthz"); err != nil {
		t.Fatal(err)
	}
	run(goBinary, "stop", "")
	if enabled, err := gateway.GatewayEnabled(home); err != nil || enabled {
		t.Fatalf("stop should disable startup: %t %v", enabled, err)
	}
	missing(filepath.Join(home, "network", "node.json"))
	assertStarted(run(rust, "start", ""))
	run(rust, "uninstall", "")
	run(rust, "uninstall", "")
	missing(definition)
	missing(filepath.Join(home, "network", "node.json"))
	if enabled, err := gateway.GatewayEnabled(home); err != nil || enabled {
		t.Fatalf("uninstall should disable startup: %t %v", enabled, err)
	}
	calls := strings.Fields(strings.TrimPrefix(string(read(filepath.Join(root, "calls"))), "\ufeff"))
	want := "register start launch disable register start launch disable register start launch unregister"
	recordGoParity(t, "scheduler-script.json", []string{fakeSchedulerScript})
	recordGoParity(t, "observations.json", replay)
	recordGoParity(t, "calls.json", calls)
	if strings.Join(calls, " ") != want {
		t.Fatalf("Task Scheduler calls: got %q want %q", calls, want)
	}
}
