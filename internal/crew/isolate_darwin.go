package crew

import (
	"errors"
	"os/exec"
	"strings"
)

const isolationSupported = true

func sandboxExecutable() (string, error) {
	path, err := exec.LookPath("/usr/bin/sandbox-exec")
	if err != nil {
		return "", errors.New("crew isolation requires /usr/bin/sandbox-exec")
	}
	return path, nil
}

func sandboxCommand(_ *exec.Cmd, args []string) ([]string, func() error, error) {
	return append(args, "--"), nil, nil
}

func sandboxArgs(workspace, home, mcpPort, modules string, executables []string) []string {
	nix := "0"
	for _, path := range executables {
		if strings.HasPrefix(path, "/nix/store/") {
			nix = "1"
			break
		}
	}
	return []string{"-p", seatbeltProfile(), "-D", "WORKSPACE=" + workspace, "-D", "HOME=" + home,
		"-D", "MODULES=" + modules, "-D", "MCP=" + "localhost:" + mcpPort,
		"-D", "NODE=" + executables[0], "-D", "CLAUDE=" + executables[1], "-D", "NIX=" + nix}
}

// Keep runtime paths as Seatbelt parameters so they are never parsed as profile source.
func seatbeltProfile() string {
	return `(version 1)
(deny default)
(import "dyld-support.sb")
(when (string=? (param "NIX") "1")
 (allow file-read* (subpath "/nix/store")))
(allow process-fork)
(allow process-exec (literal (param "NODE")) (literal (param "CLAUDE")))
(allow sysctl-read)
(allow file-read*
 (subpath "/System/Library") (subpath "/usr/lib") (subpath "/usr/share/zoneinfo") (subpath "/usr/share/icu")
 (subpath "/opt/homebrew/Cellar") (subpath "/usr/local/Cellar")
 (literal "/dev/null") (literal "/dev/random") (literal "/dev/urandom")
 (literal "/private/etc/hosts") (literal "/private/etc/resolv.conf") (literal "/private/etc/localtime")
 (literal (param "NODE")) (literal (param "CLAUDE")) (subpath (param "MODULES")))
(allow file-read* file-write* (subpath (param "HOME")) (subpath (param "WORKSPACE")))
; Node and Bun resolve canonical paths one component at a time.
(allow file-read-metadata
 (path-ancestors (param "HOME")) (path-ancestors (param "WORKSPACE"))
 (path-ancestors (param "MODULES")) (path-ancestors (param "NODE")) (path-ancestors (param "CLAUDE")))
(allow file-read-metadata file-test-existence (literal "/var"))
(allow file-write-data (literal "/dev/null"))
(allow system-socket (socket-domain AF_UNIX))
(allow system-socket (require-all (socket-domain AF_SYSTEM) (socket-protocol 2)))
(allow mach-lookup
 (global-name "com.apple.SystemConfiguration.DNSConfiguration") (global-name "com.apple.SystemConfiguration.configd")
 (global-name "com.apple.networkd") (global-name "com.apple.system.logger") (global-name "com.apple.trustd.agent"))
(allow network-outbound (remote unix-socket (literal "/private/var/run/mDNSResponder")))
(allow network-outbound (remote ip "*:443") (remote ip (param "MCP")))
`
}
