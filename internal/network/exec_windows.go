package network

import (
	"encoding/base64"
	"encoding/binary"
	"fmt"
	"os/exec"
	"syscall"
	"unicode/utf16"

	"github.com/olegpustovit/agentpack/internal/acp"
	"golang.org/x/sys/windows"
)

func shellCommand(script string) *exec.Cmd {
	// PowerShell's encoded command is UTF-16LE and survives Windows argv quoting.
	var command []byte
	script = "[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)\n" + script
	for _, c := range utf16.Encode([]rune(script)) {
		command = binary.LittleEndian.AppendUint16(command, c)
	}
	return exec.Command("powershell.exe", "-NoProfile", "-NonInteractive", "-EncodedCommand", base64.StdEncoding.EncodeToString(command))
}

func startShell(cmd *exec.Cmd) (_ func(), retErr error) {
	job, err := acp.NewWindowsJob()
	if err != nil {
		return nil, err
	}
	kill := func() { _ = windows.CloseHandle(job) }
	defer func() {
		if retErr != nil {
			kill()
		}
	}()
	// Windows PowerShell needs a console even when its streams use pipes.
	cmd.SysProcAttr = &syscall.SysProcAttr{CreationFlags: windows.CREATE_SUSPENDED | windows.CREATE_NO_WINDOW}
	if err := cmd.Start(); err != nil {
		return nil, err
	}
	defer func() {
		if retErr != nil {
			_ = cmd.Process.Kill()
			_ = cmd.Wait()
		}
	}()
	pid := uint32(cmd.Process.Pid)
	process, err := windows.OpenProcess(windows.PROCESS_SET_QUOTA|windows.PROCESS_TERMINATE, false, pid)
	if err != nil {
		return nil, fmt.Errorf("open suspended shell: %w", err)
	}
	defer windows.CloseHandle(process)
	if err := windows.AssignProcessToJobObject(job, process); err != nil {
		return nil, fmt.Errorf("assign shell job: %w", err)
	}
	if err := acp.ResumeWindowsProcess(pid); err != nil {
		return nil, err
	}
	return kill, nil
}
