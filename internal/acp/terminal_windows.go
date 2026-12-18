package acp

import (
	"errors"
	"fmt"
	"os"
	"os/exec"
	"sync"
	"syscall"
	"unsafe"

	"golang.org/x/sys/windows"
)

func startManagedTerminal(command *exec.Cmd) (_ *managedTerminal, retErr error) {
	if command == nil || command.Stdin != nil || command.Stdout != nil || command.Stderr != nil {
		return nil, errors.New("terminal command must have unassigned stdio")
	}
	job, err := NewWindowsJob()
	if err != nil {
		return nil, fmt.Errorf("create ACP terminal job: %w", err)
	}
	defer func() {
		if retErr != nil {
			_ = windows.CloseHandle(job)
		}
	}()
	reader, writer, err := os.Pipe()
	if err != nil {
		return nil, err
	}
	defer writer.Close()
	defer func() {
		if retErr != nil {
			reader.Close()
		}
	}()
	command.Stdout, command.Stderr = writer, writer
	// Run no user code until the whole tree belongs to the job.
	command.SysProcAttr = &syscall.SysProcAttr{CreationFlags: windows.CREATE_SUSPENDED | windows.CREATE_NO_WINDOW}
	if err := command.Start(); err != nil {
		return nil, err
	}
	defer func() {
		if retErr != nil {
			_ = command.Process.Kill()
			_ = command.Wait()
		}
	}()
	pid := uint32(command.Process.Pid)
	process, err := windows.OpenProcess(windows.PROCESS_SET_QUOTA|windows.PROCESS_TERMINATE, false, pid)
	if err != nil {
		return nil, fmt.Errorf("open suspended ACP terminal: %w", err)
	}
	defer windows.CloseHandle(process)
	if err := windows.AssignProcessToJobObject(job, process); err != nil {
		return nil, fmt.Errorf("assign ACP terminal job: %w", err)
	}
	if err := ResumeWindowsProcess(pid); err != nil {
		return nil, err
	}
	return &managedTerminal{
		cmd: command, done: make(chan struct{}), readOut: reader.Read, closeOut: reader.Close,
		waitCmd: func() error {
			_ = reader.Close()
			return command.Wait()
		},
		killCmd: sync.OnceValue(func() error { return windows.CloseHandle(job) }),
	}, nil
}

func terminalReadDone(err error) bool { return errors.Is(err, windows.ERROR_BROKEN_PIPE) }

// NewWindowsJob creates a job that kills its members when its last handle closes.
func NewWindowsJob() (windows.Handle, error) {
	job, err := windows.CreateJobObject(nil, nil)
	if err != nil {
		return 0, err
	}
	limits := windows.JOBOBJECT_EXTENDED_LIMIT_INFORMATION{}
	limits.BasicLimitInformation.LimitFlags = windows.JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
	if _, err := windows.SetInformationJobObject(job, windows.JobObjectExtendedLimitInformation, uintptr(unsafe.Pointer(&limits)), uint32(unsafe.Sizeof(limits))); err != nil {
		_ = windows.CloseHandle(job)
		return 0, err
	}
	return job, nil
}

// ResumeWindowsProcess starts a child after the caller assigns it to a job.
func ResumeWindowsProcess(pid uint32) error {
	snapshot, err := windows.CreateToolhelp32Snapshot(windows.TH32CS_SNAPTHREAD, 0)
	if err != nil {
		return err
	}
	defer windows.CloseHandle(snapshot)
	entry := windows.ThreadEntry32{Size: uint32(unsafe.Sizeof(windows.ThreadEntry32{}))}
	for err = windows.Thread32First(snapshot, &entry); err == nil; err = windows.Thread32Next(snapshot, &entry) {
		if entry.OwnerProcessID != pid {
			continue
		}
		thread, err := windows.OpenThread(windows.THREAD_SUSPEND_RESUME, false, entry.ThreadID)
		if err != nil {
			return err
		}
		_, err = windows.ResumeThread(thread)
		_ = windows.CloseHandle(thread)
		return err
	}
	return fmt.Errorf("find suspended process thread: %w", err)
}
