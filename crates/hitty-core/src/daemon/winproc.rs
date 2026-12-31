use std::collections::{HashSet, VecDeque};

use crate::core::cli_agent::CLIAgent;

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtQueryInformationProcess(
        process: windows_sys::Win32::Foundation::HANDLE,
        info_class: u32,
        info: *mut core::ffi::c_void,
        info_len: u32,
        return_len: *mut u32,
    ) -> i32;
    fn NtQuerySystemInformation(
        info_class: u32,
        info: *mut core::ffi::c_void,
        info_len: u32,
        return_len: *mut u32,
    ) -> i32;
}

/// Prefix of Windows' `SYSTEM_PROCESS_INFORMATION` matching `SystemProcessInformation`
/// (class 5). `working_set_private_size` holds Private Working Set bytes, the
/// same metric Windows Task Manager shows in its default Memory column.
#[repr(C)]
struct SystemProcessInformation {
    next_entry_offset: u32,
    number_of_threads: u32,
    working_set_private_size: i64,
    _reserved1: [u8; 40],
    image_name: windows_sys::Win32::Foundation::UNICODE_STRING,
    base_priority: i32,
    unique_process_id: windows_sys::Win32::Foundation::HANDLE,
}

/// Snapshot Private Working Set bytes for every running process in one syscall.
/// Private Working Set counts only resident pages exclusive to each process, so
/// summing across a process tree does not double-count shared DLL pages.
pub(crate) fn private_working_sets() -> std::collections::HashMap<u32, u64> {
    const SYSTEM_PROCESS_INFORMATION_CLASS: u32 = 5;
    const STATUS_INFO_LENGTH_MISMATCH: i32 = 0xC000_0004u32 as i32;
    const INITIAL_BYTES: usize = 512 * 1024;
    const MAX_BYTES: usize = 64 * 1024 * 1024;
    const MAX_ATTEMPTS: usize = 4;

    let mut out = std::collections::HashMap::new();
    let mut cap_bytes = INITIAL_BYTES;
    // `Vec<u64>` guarantees 8-byte alignment for `SystemProcessInformation`.
    let mut buffer = vec![0u64; cap_bytes.div_ceil(std::mem::size_of::<u64>())];
    let mut ok = false;

    for _ in 0..MAX_ATTEMPTS {
        let buf_bytes = buffer.len() * std::mem::size_of::<u64>();
        let mut needed = 0u32;
        // SAFETY: `buffer` is writable for `buf_bytes` bytes and `needed` is a valid out pointer.
        let status = unsafe {
            NtQuerySystemInformation(
                SYSTEM_PROCESS_INFORMATION_CLASS,
                buffer.as_mut_ptr().cast(),
                buf_bytes as u32,
                &mut needed,
            )
        };
        if status == 0 {
            ok = true;
            break;
        }
        if status != STATUS_INFO_LENGTH_MISMATCH {
            return out;
        }
        let next_bytes = (needed as usize)
            .saturating_add(64 * 1024)
            .max(cap_bytes.saturating_mul(2))
            .min(MAX_BYTES);
        if next_bytes <= buf_bytes {
            return out;
        }
        cap_bytes = next_bytes;
        buffer.resize(cap_bytes.div_ceil(std::mem::size_of::<u64>()), 0);
    }
    if !ok {
        return out;
    }

    let base = buffer.as_ptr().cast::<u8>();
    let buf_bytes = buffer.len() * std::mem::size_of::<u64>();
    let entry_size = std::mem::size_of::<SystemProcessInformation>();
    let entry_align = std::mem::align_of::<SystemProcessInformation>();
    let mut offset = 0usize;

    loop {
        let Some(end) = offset.checked_add(entry_size) else {
            break;
        };
        if end > buf_bytes || offset % entry_align != 0 {
            break;
        }
        // SAFETY: `offset..end` is within `buffer` and properly aligned.
        let entry = unsafe { &*base.add(offset).cast::<SystemProcessInformation>() };
        let pid = entry.unique_process_id as usize as u32;
        if pid != 0 && entry.working_set_private_size >= 0 {
            out.insert(pid, entry.working_set_private_size as u64);
        }
        if entry.next_entry_offset == 0 {
            break;
        }
        let Some(next) = offset.checked_add(entry.next_entry_offset as usize) else {
            break;
        };
        if next <= offset || next >= buf_bytes {
            break;
        }
        offset = next;
    }
    out
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Proc {
    pub pid: u32,
    pub parent: u32,
    pub name: String,
}

fn walk(procs: &[Proc], root: u32) -> Vec<(u32, u32, &str)> {
    let mut seen = HashSet::new();
    seen.insert(root);
    let mut frontier = VecDeque::new();
    frontier.push_back((root, 0u32));
    let mut out = Vec::new();
    while let Some((parent, depth)) = frontier.pop_front() {
        for p in procs {
            if p.parent == parent && p.pid != parent && seen.insert(p.pid) {
                out.push((depth + 1, p.pid, p.name.as_str()));
                frontier.push_back((p.pid, depth + 1));
            }
        }
    }
    out
}

pub(crate) fn descendants(procs: &[Proc], root: u32) -> Vec<u32> {
    let mut walked = walk(procs, root);
    walked.sort_by_key(|&(depth, ..)| std::cmp::Reverse(depth));
    walked.into_iter().map(|(_, pid, _)| pid).collect()
}

pub(crate) fn foreground_name(procs: &[Proc], shell_pid: u32) -> Option<String> {
    walk(procs, shell_pid)
        .into_iter()
        .max_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)))
        .map(|(_, _, name)| name.to_string())
}

/// A foreground program may own children (Herdr owns terminal processes), so
/// inspect the selected process's ancestry rather than only its leaf name.
pub(crate) fn foreground_app(
    procs: &[Proc],
    shell_pid: u32,
) -> Option<crate::core::foreground_app::ForegroundApp> {
    if let Some(app) = procs
        .iter()
        .find(|p| p.pid == shell_pid)
        .and_then(|p| crate::core::foreground_app::ForegroundApp::from_process_name(&p.name))
    {
        return Some(app);
    }
    let mut pid = walk(procs, shell_pid)
        .into_iter()
        .max_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)))?
        .1;
    loop {
        let process = procs.iter().find(|p| p.pid == pid)?;
        if let Some(app) =
            crate::core::foreground_app::ForegroundApp::from_process_name(&process.name)
        {
            return Some(app);
        }
        if process.parent == shell_pid {
            return None;
        }
        pid = process.parent;
    }
}

const AGENT_SCAN_MAX_DEPTH: u32 = 3;

fn detect_foreground_agent_with<F>(
    procs: &[Proc],
    shell_pid: u32,
    image_path_for: F,
    custom: &std::collections::HashMap<String, String>,
) -> Option<(CLIAgent, Vec<String>)>
where
    F: Fn(u32) -> Option<std::path::PathBuf>,
{
    detect_agent_process_with(procs, shell_pid, image_path_for, custom)
        .map(|(_, agent)| (agent, Vec::new()))
}

fn detect_agent_process_with<F>(
    procs: &[Proc],
    shell_pid: u32,
    image_path_for: F,
    custom: &std::collections::HashMap<String, String>,
) -> Option<(u32, CLIAgent)>
where
    F: Fn(u32) -> Option<std::path::PathBuf>,
{
    let mut root = shell_pid;
    'launchers: for _ in 0..=AGENT_SCAN_MAX_DEPTH {
        for (depth, pid, name) in walk(procs, root) {
            if depth > AGENT_SCAN_MAX_DEPTH {
                break;
            }

            let launcher = name.to_ascii_lowercase();
            if launcher == "codex.exe"
                && image_path_for(pid)
                    .is_some_and(|path| super::codex_launch::is_launcher_path(&path))
            {
                // Our native forwarder is transparent. Re-root the bounded scan
                // so npm's PowerShell -> node -> Codex chain still fits, and the
                // input owner is Codex rather than a parent waiting for its exit.
                root = pid;
                continue 'launchers;
            }
            let mut agent =
                CLIAgent::detect_from_argv_with(std::slice::from_ref(&launcher), custom);
            if agent.is_none()
                && let Some(path) = image_path_for(pid)
            {
                // Script-installed agents often leave only a generic interpreter
                // in ToolHelp (`node.exe`). The image path still carries the
                // package name (`...\cursor-agent\...\node.exe`). That is not
                // argv — feeding the whole path to the argv detector would
                // treat a home folder named `claude` as Claude.
                agent = CLIAgent::detect_from_image_path_with(&path, custom);
            }
            if let Some(agent) = agent {
                // A background server is not a fresh client in the shell's
                // directory. It can outlive the client that launched it.
                if agent == CLIAgent::Codex
                    && process_argv(pid)
                        .is_some_and(|argv| super::procinfo::codex_shared_server(&argv))
                {
                    continue;
                }
                // ToolHelp does not expose the command line. An invented argv is
                // unsafe to replay for session resume (especially interpreter
                // wrappers), so this probe reports identity only.
                return Some((pid, agent));
            }
        }
        return None;
    }
    None
}

pub(crate) fn foreground_agent_input(
    procs: &[Proc],
    shell_pid: u32,
    custom: &std::collections::HashMap<String, String>,
) -> (Option<(CLIAgent, Vec<String>)>, bool) {
    let Some((pid, agent)) = detect_agent_process_with(procs, shell_pid, image_path, custom) else {
        return (None, false);
    };
    let input = console_input(pid);
    let suspended = agent_input_suspended_with(procs, pid, |child| {
        let Some(input) = &input else { return false };
        console_input(child).is_some_and(|child_input| unsafe {
            windows_sys::Win32::Foundation::CompareObjectHandles(input.0, child_input.0) != 0
        })
    });
    (Some((agent, Vec::new())), suspended)
}

pub(crate) fn foreground_agent(
    shell_pid: u32,
    custom: &std::collections::HashMap<String, String>,
) -> Option<(CLIAgent, Vec<String>)> {
    detect_foreground_agent_with(&snapshot(), shell_pid, image_path, custom)
}

fn agent_input_suspended_with(
    procs: &[Proc],
    agent_pid: u32,
    shares_input: impl Fn(u32) -> bool,
) -> bool {
    // MCP servers use pipes or a separate PTY. An external editor inherits
    // this console's input, even when its launcher is several levels deep.
    walk(procs, agent_pid)
        .into_iter()
        .any(|(_, pid, _)| shares_input(pid))
}

struct ProcessInput(windows_sys::Win32::Foundation::HANDLE);

impl Drop for ProcessInput {
    fn drop(&mut self) {
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

fn console_input(pid: u32) -> Option<ProcessInput> {
    let input = duplicate_stdin(pid)?;
    let mut mode = 0;
    (unsafe { windows_sys::Win32::System::Console::GetConsoleMode(input.0, &mut mode) } != 0)
        .then_some(input)
}

fn duplicate_stdin(pid: u32) -> Option<ProcessInput> {
    use windows_sys::Win32::Foundation::{CloseHandle, DUPLICATE_SAME_ACCESS, DuplicateHandle};
    use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, OpenProcess, PROCESS_DUP_HANDLE, PROCESS_QUERY_INFORMATION,
        PROCESS_VM_READ,
    };

    #[repr(C)]
    struct BasicInfo {
        exit_status: usize,
        peb: usize,
        affinity: usize,
        priority: usize,
        pid: usize,
        parent: usize,
    }

    unsafe {
        let process = OpenProcess(
            PROCESS_DUP_HANDLE | PROCESS_QUERY_INFORMATION | PROCESS_VM_READ,
            0,
            pid,
        );
        if process.is_null() {
            return None;
        }
        let result = (|| {
            let mut info: BasicInfo = std::mem::zeroed();
            if NtQueryInformationProcess(
                process,
                0,
                (&mut info as *mut BasicInfo).cast(),
                size_of::<BasicInfo>() as u32,
                std::ptr::null_mut(),
            ) != 0
            {
                return None;
            }
            let mut peb32 = 0usize;
            // ProcessWow64Information supplies the 32-bit PEB for an x86 child.
            let status = NtQueryInformationProcess(
                process,
                26,
                (&mut peb32 as *mut usize).cast(),
                size_of::<usize>() as u32,
                std::ptr::null_mut(),
            );
            if status != 0 {
                return None;
            }
            let (peb, width) = if peb32 != 0 {
                (peb32, 4)
            } else {
                (info.peb, size_of::<usize>())
            };
            let read_pointer = |address: usize| -> Option<usize> {
                let mut bytes = [0u8; 8];
                let mut read = 0usize;
                if ReadProcessMemory(
                    process,
                    address as *const _,
                    bytes.as_mut_ptr().cast(),
                    width,
                    &mut read,
                ) == 0
                    || read != width
                {
                    return None;
                }
                usize::try_from(u64::from_le_bytes(bytes)).ok()
            };
            // PEB.ProcessParameters and RTL_USER_PROCESS_PARAMETERS.StandardInput.
            let params = read_pointer(peb.checked_add(if width == 4 { 0x10 } else { 0x20 })?)?;
            let stdin = read_pointer(params.checked_add(if width == 4 { 0x18 } else { 0x20 })?)?;
            let mut handle = std::ptr::null_mut();
            if DuplicateHandle(
                process,
                stdin as *mut _,
                GetCurrentProcess(),
                &mut handle,
                0,
                0,
                DUPLICATE_SAME_ACCESS,
            ) == 0
            {
                return None;
            }
            Some(ProcessInput(handle))
        })();
        CloseHandle(process);
        result
    }
}

/// The OpenSSH client in this pane's process tree, if one is the hop the
/// shell is sitting in — the Windows counterpart of reading `ssh` off the
/// Unix foreground pgid.
pub(crate) fn foreground_ssh(
    procs: &[Proc],
    shell_pid: u32,
) -> Option<crate::daemon::protocol::RemoteContext> {
    detect_foreground_ssh_with(procs, shell_pid, process_argv, |pid| {
        shares_pane_input(shell_pid, pid)
    })
}

// GetConsoleMode can fail with ERROR_INVALID_HANDLE in the detached daemon
// even for ConPTY input. Require the same character device as the shell:
// a pipe, redirected file, NUL or a separate terminal is not this pane.
fn shares_pane_input(shell_pid: u32, pid: u32) -> bool {
    use windows_sys::Win32::Foundation::CompareObjectHandles;
    use windows_sys::Win32::Storage::FileSystem::{FILE_TYPE_CHAR, GetFileType};

    let Some(input) = duplicate_stdin(pid) else {
        return false;
    };
    if unsafe { GetFileType(input.0) } != FILE_TYPE_CHAR {
        return false;
    }
    pid == shell_pid
        || duplicate_stdin(shell_pid)
            .is_some_and(|shell| unsafe { CompareObjectHandles(input.0, shell.0) != 0 })
}

fn detect_foreground_ssh_with<F>(
    procs: &[Proc],
    shell_pid: u32,
    argv_for: F,
    has_console_input: impl Fn(u32) -> bool,
) -> Option<crate::daemon::protocol::RemoteContext>
where
    F: Fn(u32) -> Option<Vec<String>>,
{
    use crate::daemon::remote::{is_ssh_program, parse_ssh_invocation};

    let ssh_from = |pid: u32, name: &str| {
        // An exiting ssh.exe can outlive its readable command line in
        // ToolHelp. Its image alone says nothing about a login or its host.
        if !is_ssh_program(name) {
            return None;
        }
        let invocation = parse_ssh_invocation(&argv_for(pid)?)?;
        has_console_input(pid).then_some(invocation.context)
    };

    if let Some(shell) = procs.iter().find(|p| p.pid == shell_pid)
        && let Some(ctx) = ssh_from(shell.pid, &shell.name)
    {
        return Some(ctx);
    }
    for (depth, pid, name) in walk(procs, shell_pid) {
        if depth > AGENT_SCAN_MAX_DEPTH {
            break;
        }
        if let Some(ctx) = ssh_from(pid, name) {
            return Some(ctx);
        }
    }
    None
}

/// The process command line, split the way `CommandLineToArgvW` would.
///
/// ToolHelp only names the image. An interactive `ssh user@host` hop is
/// identified by argv; without it we can still see `ssh.exe` in the tree but
/// not the destination.
pub(super) fn process_argv(pid: u32) -> Option<Vec<String>> {
    let line = process_command_line(pid)?;
    let argv = split_command_line(&line);
    (!argv.is_empty()).then_some(argv)
}

fn process_command_line(pid: u32) -> Option<String> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};

    const PROCESS_COMMAND_LINE_INFORMATION: u32 = 60;

    #[repr(C)]
    struct UnicodeString {
        length: u16,
        maximum_length: u16,
        buffer: *const u16,
    }

    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return None;
        }
        let mut needed = 0u32;
        let _ = NtQueryInformationProcess(
            handle,
            PROCESS_COMMAND_LINE_INFORMATION,
            std::ptr::null_mut(),
            0,
            &mut needed,
        );
        if needed == 0 || needed as usize > 64 * 1024 {
            CloseHandle(handle);
            return None;
        }
        let mut buf = vec![0u8; needed as usize];
        let status = NtQueryInformationProcess(
            handle,
            PROCESS_COMMAND_LINE_INFORMATION,
            buf.as_mut_ptr().cast(),
            needed,
            &mut needed,
        );
        CloseHandle(handle);
        if status != 0 || (needed as usize) < std::mem::size_of::<UnicodeString>() {
            return None;
        }
        let us = buf.as_ptr().cast::<UnicodeString>();
        let length = (*us).length as usize / 2;
        let buffer = (*us).buffer;
        if buffer.is_null() || length == 0 {
            return None;
        }
        let start = buf.as_ptr() as usize;
        let end = start + buf.len();
        let ptr = buffer as usize;
        if ptr < start || ptr.saturating_add(length.saturating_mul(2)) > end {
            return None;
        }
        Some(String::from_utf16_lossy(std::slice::from_raw_parts(
            buffer, length,
        )))
    }
}

// A duplicate shares pending I/O with the original. An empty name relative to
// the handle reopens the same object for metadata without waiting behind a
// synchronous lock request. Unlike ReOpenFile this also works on directories
// with outstanding change notifications.
fn reopen_for_attributes(
    file: &std::os::windows::io::OwnedHandle,
) -> Option<std::os::windows::io::OwnedHandle> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Wdk::Foundation::OBJECT_ATTRIBUTES;
    use windows_sys::Wdk::Storage::FileSystem::NtOpenFile;
    use windows_sys::Win32::Foundation::UNICODE_STRING;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    };
    let name = UNICODE_STRING {
        Length: 0,
        MaximumLength: 0,
        Buffer: std::ptr::null_mut(),
    };
    let attributes = OBJECT_ATTRIBUTES {
        Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: file.as_raw_handle(),
        ObjectName: &name,
        Attributes: 0,
        SecurityDescriptor: std::ptr::null(),
        SecurityQualityOfService: std::ptr::null(),
    };
    let mut handle = std::ptr::null_mut();
    let mut status = std::mem::MaybeUninit::uninit();
    // SAFETY: the borrowed handle and empty name live through the call.
    // Only a successful open transfers a new handle to the caller.
    unsafe {
        let result = NtOpenFile(
            &mut handle,
            FILE_READ_ATTRIBUTES,
            &attributes,
            status.as_mut_ptr(),
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            0,
        );
        (result == 0).then(|| OwnedHandle::from_raw_handle(handle))
    }
}

/// Files held by one process. In particular, a Codex resume opens its rollout
/// before it emits SessionStart, so that file identifies the active session.
pub(crate) fn open_files(pid: u32) -> Vec<std::path::PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::Foundation::{
        CloseHandle, DUPLICATE_SAME_ACCESS, DuplicateHandle, WAIT_TIMEOUT,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_TYPE_DISK, GetFileType, GetFinalPathNameByHandleW,
    };
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, OpenProcess, PROCESS_DUP_HANDLE, PROCESS_QUERY_INFORMATION,
        WaitForSingleObject,
    };

    #[repr(C)]
    struct HandleEntry {
        handle: windows_sys::Win32::Foundation::HANDLE,
        handle_count: usize,
        pointer_count: usize,
        access: u32,
        object_type: u32,
        attributes: u32,
        reserved: u32,
    }

    let mut paths = Vec::new();
    unsafe {
        let process = OpenProcess(PROCESS_DUP_HANDLE | PROCESS_QUERY_INFORMATION, 0, pid);
        if process.is_null() {
            return paths;
        }
        let mut buffer = vec![0usize; 8192];
        let mut needed = 0u32;
        let mut status = NtQueryInformationProcess(
            process,
            51,
            buffer.as_mut_ptr().cast(),
            (buffer.len() * size_of::<usize>()) as u32,
            &mut needed,
        );
        if status != 0
            && needed as usize > buffer.len() * size_of::<usize>()
            && needed <= 1024 * 1024
        {
            buffer.resize((needed as usize).div_ceil(size_of::<usize>()), 0);
            status = NtQueryInformationProcess(
                process,
                51,
                buffer.as_mut_ptr().cast(),
                (buffer.len() * size_of::<usize>()) as u32,
                &mut needed,
            );
        }
        if status == 0 {
            let header_size = 2 * size_of::<usize>();
            let capacity =
                (buffer.len() * size_of::<usize>() - header_size) / size_of::<HandleEntry>();
            let entries = buffer.as_ptr().byte_add(header_size).cast::<HandleEntry>();
            let mut name = vec![0u16; 32768];
            for i in 0..buffer[0].min(capacity) {
                let mut duplicate = std::ptr::null_mut();
                if DuplicateHandle(
                    process,
                    (*entries.add(i)).handle,
                    GetCurrentProcess(),
                    &mut duplicate,
                    0,
                    0,
                    DUPLICATE_SAME_ACCESS,
                ) == 0
                {
                    continue;
                }
                let file = OwnedHandle::from_raw_handle(duplicate);
                if GetFileType(file.as_raw_handle()) != FILE_TYPE_DISK {
                    continue;
                }
                // A busy second conversation must never look absent.
                let file = if WaitForSingleObject(file.as_raw_handle(), 0) == WAIT_TIMEOUT {
                    let Some(reopened) = reopen_for_attributes(&file) else {
                        paths.clear();
                        break;
                    };
                    reopened
                } else {
                    file
                };
                let len = GetFinalPathNameByHandleW(
                    file.as_raw_handle(),
                    name.as_mut_ptr(),
                    name.len() as u32,
                    0,
                ) as usize;
                if len == 0 || len >= name.len() {
                    // A partial set cannot establish a unique conversation.
                    paths.clear();
                    break;
                }
                paths.push(std::ffi::OsString::from_wide(&name[..len]).into());
            }
        }
        CloseHandle(process);
    }
    paths
}

/// Whitespace-and-quotes split. Enough for `ssh -p 22 user@host`; it is not
/// a full `CommandLineToArgvW`.
fn split_command_line(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    for c in line.chars() {
        match c {
            '"' => in_quotes = !in_quotes,
            c if c.is_whitespace() && !in_quotes => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

pub(crate) fn snapshot() -> Vec<Proc> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };

    let mut out = Vec::new();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE {
            return out;
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        if Process32FirstW(snap, &mut entry) != 0 {
            loop {
                out.push(Proc {
                    pid: entry.th32ProcessID,
                    parent: entry.th32ParentProcessID,
                    name: exe_name(&entry.szExeFile),
                });
                if Process32NextW(snap, &mut entry) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snap);
    }
    out
}

pub(crate) fn terminate(pid: u32) {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_TERMINATE, TerminateProcess};
    unsafe {
        let handle = OpenProcess(PROCESS_TERMINATE, 0, pid);
        if !handle.is_null() {
            TerminateProcess(handle, 1);
            CloseHandle(handle);
        }
    }
}

fn exe_name(raw: &[u16]) -> String {
    let len = raw.iter().position(|&c| c == 0).unwrap_or(raw.len());
    String::from_utf16_lossy(&raw[..len])
}

/// The full image path of a running process, or `None` for one this user
/// cannot query (system processes, another session's).
pub(crate) fn image_path(pid: u32) -> Option<std::path::PathBuf> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
        QueryFullProcessImageNameW,
    };

    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return None;
        }
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(handle, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut len);
        CloseHandle(handle);
        if ok == 0 {
            return None;
        }
        Some(std::path::PathBuf::from(String::from_utf16_lossy(
            &buf[..len as usize],
        )))
    }
}

/// When the process started, or `None` for one this user cannot query. What
/// makes a pid an identity: a process claiming to be the writer of a file
/// must have started *before* that file was written, or it merely inherited
/// the writer's number.
pub(crate) fn creation_time(pid: u32) -> Option<std::time::SystemTime> {
    use windows_sys::Win32::Foundation::{CloseHandle, FILETIME};
    use windows_sys::Win32::System::Threading::{
        GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return None;
        }
        let mut creation: FILETIME = std::mem::zeroed();
        let mut exit: FILETIME = std::mem::zeroed();
        let mut kernel: FILETIME = std::mem::zeroed();
        let mut user: FILETIME = std::mem::zeroed();
        let ok = GetProcessTimes(handle, &mut creation, &mut exit, &mut kernel, &mut user);
        CloseHandle(handle);
        if ok == 0 {
            return None;
        }
        let ticks = (u64::from(creation.dwHighDateTime) << 32) | u64::from(creation.dwLowDateTime);
        // FILETIME counts 100 ns ticks from 1601-01-01; Unix time starts
        // 11 644 473 600 seconds later.
        let unix_ticks = ticks.checked_sub(11_644_473_600 * 10_000_000)?;
        Some(
            std::time::UNIX_EPOCH
                + std::time::Duration::new(
                    unix_ticks / 10_000_000,
                    (unix_ticks % 10_000_000) as u32 * 100,
                ),
        )
    }
}

/// Waits until the process is gone, up to `timeout`. Returns whether it exited
/// in time. An absent pid has exited; access denied or another observation
/// error does not prove that an elevated process has stopped.
pub(crate) fn wait_for_exit(pid: u32, timeout: std::time::Duration) -> bool {
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_INVALID_PARAMETER, GetLastError, WAIT_OBJECT_0,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
    };

    unsafe {
        let handle = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        if handle.is_null() {
            return GetLastError() == ERROR_INVALID_PARAMETER;
        }
        let millis = timeout.as_millis().min(u128::from(u32::MAX - 1)) as u32;
        let result = WaitForSingleObject(handle, millis);
        CloseHandle(handle);
        result == WAIT_OBJECT_0
    }
}

/// Terminates every pid in order and waits for each to release its image,
/// all bounded by the one `deadline` — never a fresh timeout per process.
/// Callers pass parents after children when a parent could respawn one.
pub(crate) fn terminate_and_wait_all(pids: &[u32], deadline: std::time::Instant) {
    for &pid in pids {
        terminate(pid);
    }
    for &pid in pids {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        if !wait_for_exit(pid, left) {
            log::warn!("process {pid} did not exit in time");
        }
    }
}

/// Terminates every descendant of `root` and waits for them to release their
/// images, bounded by `timeout` overall. Deepest-first, like the per-pane
/// kill, so a parent never respawns a child we already visited.
pub(crate) fn reap_descendants_of(root: u32, timeout: std::time::Duration) {
    let procs = snapshot();
    terminate_and_wait_all(
        &owned_descendants(&procs, root),
        std::time::Instant::now() + timeout,
    );
}

/// hc may start the shared core from `hc connect`, making it a descendant.
/// A long-lived core can also inherit an unrelated ancestor through PID reuse.
/// Neither case grants the daemon ownership of it or of its terminal holders.
pub(crate) fn owned_descendants(procs: &[Proc], root: u32) -> Vec<u32> {
    let override_name = std::env::var_os("HITTY_HC_BIN").and_then(|path| {
        std::path::Path::new(&path)
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
    });
    reap_targets_except_hc(procs, root, override_name.as_deref())
}

fn reap_targets_except_hc(procs: &[Proc], root: u32, hc_override: Option<&str>) -> Vec<u32> {
    let mut targets = descendants(procs, root);
    let mut protected = HashSet::new();
    // Only protect hc below the root. Hitty itself may have been launched
    // from an hc terminal; that ancestor does not own Hitty's native panes.
    for process in procs.iter().filter(|p| targets.contains(&p.pid)) {
        if process.name.eq_ignore_ascii_case("hc.exe")
            || process.name.eq_ignore_ascii_case("herdr-core.exe")
            || hc_override.is_some_and(|name| process.name.eq_ignore_ascii_case(name))
        {
            protected.insert(process.pid);
            protected.extend(descendants(procs, process.pid));
        }
    }
    targets.retain(|pid| !protected.contains(pid));
    targets
}

// The stop helper is a child of Setup or the uninstaller. Keep that process
// chain alive even when an ancestor runs from the directory being cleared.
fn caller_chain(procs: &[Proc]) -> HashSet<u32> {
    let mut chain = HashSet::new();
    let mut pid = std::process::id();
    while pid > 4 && chain.insert(pid) {
        let Some(process) = procs.iter().find(|process| process.pid == pid) else {
            break;
        };
        pid = process.parent;
    }
    chain
}

pub(crate) fn caller_image_paths() -> Vec<std::path::PathBuf> {
    caller_chain(&snapshot())
        .into_iter()
        .filter_map(image_path)
        .filter_map(|path| std::fs::canonicalize(path).ok())
        .collect()
}

/// Pids (other than the caller and its ancestors) whose image lives under
/// `dir`. These are the processes that keep Windows from replacing the files
/// there: a stale daemon, or ConPTY hosts orphaned by a daemon that never got
/// to shut down.
pub(crate) fn processes_running_from(dir: &std::path::Path) -> Vec<u32> {
    let procs = snapshot();
    let protected = caller_chain(&procs);
    // Image paths come back in long, resolved form, so a `dir` spelled
    // through a junction, a subst drive, or an 8.3 short name would never
    // prefix-match them. Trying the canonical spelling as well closes that —
    // one syscall for the directory, not one per process. (A miss here still
    // cannot let an installer proceed over a lock: `wait_until_images_unlocked`
    // probes the files themselves and its callers abort on timeout.)
    let canonical = std::fs::canonicalize(dir).ok().and_then(|real| {
        let text = real.to_str()?;
        Some(std::path::PathBuf::from(
            text.strip_prefix(r"\\?\").unwrap_or(text),
        ))
    });
    procs
        .iter()
        .filter(|p| p.pid > 4 && !protected.contains(&p.pid))
        .filter(|p| {
            image_path(p.pid).is_some_and(|image| {
                path_is_under(&image, dir)
                    || canonical
                        .as_deref()
                        .is_some_and(|canonical| path_is_under(&image, canonical))
            })
        })
        .map(|p| p.pid)
        .collect()
}

/// Whether `path` names a file inside `dir`, the way the filesystem sees it:
/// case-insensitive, and only at a component boundary so `...\hitty-two` is not
/// inside `...\hitty`.
pub(crate) fn path_is_under(path: &std::path::Path, dir: &std::path::Path) -> bool {
    let (Some(path), Some(dir)) = (path.to_str(), dir.to_str()) else {
        return false;
    };
    let path = path.to_lowercase().replace('/', "\\");
    let mut dir = dir
        .trim_end_matches(['\\', '/'])
        .to_lowercase()
        .replace('/', "\\");
    if dir.is_empty() {
        return false;
    }
    dir.push('\\');
    path.starts_with(&dir)
}

/// Makes Ctrl+C reach the processes this one goes on to spawn.
///
/// Windows keeps an "ignore Ctrl+C" bit per process, and a child inherits it at
/// creation. Anything that sets it on the daemon — being created with
/// `CREATE_NEW_PROCESS_GROUP`, or simply being launched from a shell that
/// already had it — silently disarms Ctrl+C in every pane, because the pane's
/// shell and everything it runs are all descendants. The pane still writes 0x03
/// into the pty and conhost still turns it into a keypress; what never happens
/// is the CTRL_C_EVENT, so `go run` and `npm install` keep going (#451, #314).
///
/// A `NULL` routine with `FALSE` clears the bit, and it is what descendants
/// created afterwards inherit. Cheap and idempotent, so the pane spawn path
/// calls it rather than relying on a single well-placed call at startup.
pub(crate) fn allow_ctrl_c_in_children() {
    // SAFETY: A NULL handler routine is the documented spelling of "stop
    // ignoring Ctrl+C"; there is no handler list entry to keep alive.
    unsafe {
        windows_sys::Win32::System::Console::SetConsoleCtrlHandler(None, 0);
    }
}

#[cfg(test)]
mod ctrl_c_tests {
    use std::io::{Read as _, Write as _};
    use std::os::windows::process::CommandExt as _;
    use std::process::Command;
    use std::time::{Duration, Instant};

    use portable_pty::{CommandBuilder, PtySize, native_pty_system};

    const RESULT_ENV: &str = "HITTY_CTRL_C_INHERITED_IGNORE_RESULT";
    const TEST_NAME: &str =
        "daemon::winproc::ctrl_c_tests::a_pane_survives_an_inherited_ignore_ctrl_c";

    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    /// The reported bug (#451, #314): nothing in a hitty pane could be
    /// interrupted, so `go run` and `npm install` ran on after Ctrl+C.
    ///
    /// The keystroke path was never at fault — the pane does write 0x03 into the
    /// pty, and conhost does turn it into a keypress. What never happened was
    /// the CTRL_C_EVENT, because the daemon carried Windows' "ignore Ctrl+C"
    /// process state and every ConPTY child inherits it.
    ///
    /// So the state has to be *inherited* here rather than switched on in
    /// place — that is the shape the daemon was in, and it is the only version a
    /// single `SetConsoleCtrlHandler(NULL, FALSE)` has to be able to undo. An
    /// intermediate process created exactly as the daemon used to be supplies
    /// it, and then runs both arms: a pane spawned without the fix must hang,
    /// and a pane spawned after it must not. Testing only the second arm would
    /// pass on its own on a machine whose runner never had the bit set.
    #[test]
    fn a_pane_survives_an_inherited_ignore_ctrl_c() {
        if let Some(result) = std::env::var_os(RESULT_ENV) {
            let unfixed = interruptible();
            super::allow_ctrl_c_in_children();
            let fixed = interruptible();
            std::fs::write(result, format!("{unfixed} {fixed}")).expect("write the arms' verdict");
            return;
        }

        let result =
            std::env::temp_dir().join(format!("hitty-pane-ctrl-c-{}.txt", std::process::id()));
        // The probe runs a real ConPTY, and on CI runners it occasionally dies
        // before reaching an arm — upstream main has failed the same way with
        // no code change behind it. A dead probe says nothing about the fix, so
        // retry it; a real breakage fails every attempt and is reported below
        // with the probe's own output.
        let mut failure = None;
        for _ in 0..3 {
            let _ = std::fs::remove_file(&result);
            let output = Command::new(std::env::current_exe().expect("locate the test executable"))
                .args(["--exact", TEST_NAME, "--nocapture"])
                .env(RESULT_ENV, &result)
                .env("RUST_BACKTRACE", "1")
                // Exactly how the daemon used to be created. CREATE_NEW_PROCESS_GROUP
                // is what leaves the inherited ignore behind.
                .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW)
                .stdin(std::process::Stdio::null())
                .output()
                .expect("run the arms in a process that inherits the ignore");
            if output.status.success() {
                failure = None;
                break;
            }
            failure = Some(output);
        }
        if let Some(output) = failure {
            panic!(
                "the inner test process must finish (three attempts): {}\nstdout:\n{}\nstderr:\n{}",
                output.status,
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr),
            );
        }

        let verdict = std::fs::read_to_string(&result).unwrap_or_else(|_| "MISSING".into());
        let _ = std::fs::remove_file(&result);
        assert_eq!(
            verdict.trim(),
            "false true",
            "a pane spawned under an inherited ignore must be interruptible only after \
             allow_ctrl_c_in_children (got `{}`); `true true` means the ignore never took \
             hold and the test proves nothing, `false false` is the bug in #451 and #314",
            verdict.trim()
        );
    }

    /// Runs a shell in a pane the way `DaemonPane::spawn` does, interrupts a
    /// command that would otherwise never end, and reports whether the shell
    /// came back.
    ///
    /// The observable is the shell, not the interrupted command: after the ^C,
    /// `cmd` gets its prompt back and acts on the `exit` typed behind it. If the
    /// ^C is swallowed, `ping` still owns the console, the `exit` is never read,
    /// and the shell outlives the deadline. Nothing here reads a message, so it
    /// holds on a non-English Windows too.
    fn interruptible() -> bool {
        let pty = native_pty_system()
            .openpty(PtySize {
                rows: 24,
                cols: 80,
                pixel_width: 0,
                pixel_height: 0,
            })
            .expect("open a pty the way a pane does");
        let mut child = pty
            .slave
            .spawn_command(CommandBuilder::new("cmd.exe"))
            .expect("spawn the shell");
        drop(pty.slave);

        // ConPTY stalls its client once the output pipe fills, so this has to
        // keep running whatever else happens. The byte count it keeps is how the
        // test paces itself instead of guessing at sleeps.
        let mut reader = pty.master.try_clone_reader().expect("clone the reader");
        let written = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = std::sync::Arc::clone(&written);
        std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            while let Ok(n) = reader.read(&mut buf) {
                if n == 0 {
                    break;
                }
                counter.fetch_add(n, std::sync::atomic::Ordering::Relaxed);
            }
        });
        let bytes = || written.load(std::sync::atomic::Ordering::Relaxed);
        // Waits for `rounds` separate batches of output. Two of them means the
        // running command is producing its own lines on its own schedule, which
        // is the only reliable sign that it — not the shell — holds the console.
        // Interrupting before that reaches nobody, and would look like this bug
        // on a slow machine for a reason that has nothing to do with the fix.
        let settle = |rounds: usize| {
            let give_up = Instant::now() + Duration::from_secs(20);
            for _ in 0..rounds {
                let before = bytes();
                while bytes() == before && Instant::now() < give_up {
                    std::thread::sleep(Duration::from_millis(50));
                }
                std::thread::sleep(Duration::from_millis(300));
            }
        };

        let mut writer = pty.master.take_writer().expect("take the writer");
        let mut type_in = |keys: &[u8]| {
            writer.write_all(keys).expect("write to the pty");
            writer.flush().expect("flush the pty");
        };
        settle(1); // the shell's banner and first prompt
        // Runs until interrupted, and holds the console while it does.
        type_in(b"ping -t 127.0.0.1\r");
        settle(3); // the echoed line, then replies on ping's own clock
        type_in(&[0x03]);
        std::thread::sleep(Duration::from_millis(500));
        type_in(b"exit\r");

        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            match child.try_wait().expect("poll the shell") {
                Some(_) => return true,
                None if Instant::now() >= deadline => {
                    // Killing the shell leaves the `ping` it never interrupted
                    // running forever, so take the subtree with it. Read the
                    // subtree while the shell is still alive: once it is gone
                    // its pid can be handed to somebody else, and a snapshot
                    // taken after that names a stranger's children.
                    let doomed = child
                        .process_id()
                        .map(|shell| super::descendants(&super::snapshot(), shell))
                        .unwrap_or_default();
                    let _ = child.kill();
                    let _ = child.wait();
                    super::terminate_and_wait_all(&doomed, Instant::now() + Duration::from_secs(2));
                    return false;
                }
                None => std::thread::sleep(Duration::from_millis(100)),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(pid: u32, parent: u32, name: &str) -> Proc {
        Proc {
            pid,
            parent,
            name: name.to_string(),
        }
    }

    #[test]
    fn the_metadata_probe_also_reopens_watched_directories() {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OVERLAPPED, FILE_LIST_DIRECTORY,
        };

        let dir = tempfile::tempdir().unwrap();
        let watch = std::fs::OpenOptions::new()
            .access_mode(FILE_LIST_DIRECTORY)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OVERLAPPED)
            .open(dir.path())
            .unwrap();
        let reopened = reopen_for_attributes(&watch.into()).unwrap();
        assert!(std::fs::File::from(reopened).metadata().unwrap().is_dir());
    }

    #[test]
    fn descendants_collects_only_the_shell_subtree() {
        let procs = vec![
            p(1, 0, "System"),
            p(100, 1, "powershell.exe"),
            p(200, 100, "git.exe"),
            p(300, 200, "less.exe"),
            p(201, 100, "node.exe"),
            p(999, 1, "explorer.exe"),
        ];
        let mut got = descendants(&procs, 100);
        got.sort();
        assert_eq!(got, vec![200, 201, 300]);
    }

    #[test]
    fn descendants_are_ordered_deepest_first() {
        let procs = vec![p(100, 1, "sh"), p(200, 100, "a"), p(300, 200, "b")];
        assert_eq!(descendants(&procs, 100), vec![300, 200]);
    }

    #[test]
    fn descendants_survive_a_pid_reuse_cycle() {
        let procs = vec![p(100, 200, "a"), p(200, 100, "b")];
        assert_eq!(descendants(&procs, 100), vec![200]);
    }

    #[test]
    fn descendants_survive_self_parenting() {
        let procs = vec![p(100, 1, "sh"), p(100, 100, "self")];
        assert!(descendants(&procs, 100).is_empty());
    }

    #[test]
    fn descendants_empty_without_children() {
        let procs = vec![p(100, 1, "sh"), p(999, 1, "other")];
        assert!(descendants(&procs, 100).is_empty());
    }

    #[test]
    fn daemon_reaping_excludes_shared_core_and_all_its_holders() {
        for name in ["hc.exe", "HC.EXE", "herdr-core.exe", "custom-core.exe"] {
            let procs = vec![
                p(100, 1, "hitty-server.exe"),
                p(101, 100, "OpenConsole.exe"),
                p(102, 100, "cmd.exe"),
                p(200, 100, name),
                p(201, 200, name),
                p(202, 201, "holder.exe"),
                p(203, 202, "powershell.exe"),
            ];
            let mut targets = reap_targets_except_hc(&procs, 100, Some("custom-core.exe"));
            targets.sort();
            assert_eq!(targets, [101, 102], "shared core subtree: {name}");
        }
    }

    #[test]
    fn reused_daemon_ancestor_does_not_grant_ownership_of_an_existing_core() {
        // The original parent of hc exited long ago; its PID now names one
        // of this daemon's native shells. ToolHelp still reports the old PID.
        let procs = vec![
            p(100, 1, "hitty-server.exe"),
            p(200, 100, "cmd.exe"),
            p(300, 200, "hc.exe"),
            p(400, 300, "OpenConsole.exe"),
            p(500, 400, "cmd.exe"),
        ];
        assert_eq!(reap_targets_except_hc(&procs, 100, None), [200]);
        assert!(reap_targets_except_hc(&procs, 200, None).is_empty());
    }

    #[test]
    fn daemon_started_inside_hc_still_reaps_its_own_native_children() {
        let procs = vec![
            p(9, 1, "hc.exe"),
            p(10, 9, "cmd.exe"),
            p(100, 10, "hitty-server.exe"),
            p(101, 100, "OpenConsole.exe"),
            p(102, 100, "cmd.exe"),
            p(103, 102, "powershell.exe"),
            p(200, 100, "hc.exe"),
            p(201, 200, "holder.exe"),
        ];
        assert_eq!(reap_targets_except_hc(&procs, 100, None), [103, 101, 102]);
        assert_eq!(reap_targets_except_hc(&procs, 102, None), [103]);
    }

    #[test]
    fn foreground_name_is_the_deepest_command() {
        let procs = vec![
            p(100, 1, "powershell.exe"),
            p(200, 100, "git.exe"),
            p(300, 200, "less.exe"),
        ];
        assert_eq!(foreground_name(&procs, 100).as_deref(), Some("less.exe"));
    }

    #[test]
    fn foreground_name_is_none_at_idle_prompt() {
        let procs = vec![p(100, 1, "powershell.exe"), p(999, 1, "explorer.exe")];
        assert_eq!(foreground_name(&procs, 100), None);
    }

    #[test]
    fn herdr_remains_the_foreground_app_when_it_owns_nested_processes() {
        use crate::core::foreground_app::ForegroundApp;

        let procs = vec![
            p(100, 1, "cmd.exe"),
            p(200, 100, "herdr.exe"),
            p(300, 200, "powershell.exe"),
            p(400, 300, "codex.exe"),
        ];
        assert_eq!(foreground_app(&procs, 100), Some(ForegroundApp::Herdr));
        assert_eq!(
            detect_foreground_agent_with(&procs, 100, |_| None, &std::collections::HashMap::new(),)
                .map(|(agent, _)| agent),
            Some(CLIAgent::Codex),
            "Herdr and its nested agent can both be reported for one pane"
        );
        assert_eq!(foreground_app(&procs, 300), None);
        assert_eq!(foreground_app(&[p(100, 1, "cmd.exe")], 100), None);
        assert_eq!(
            foreground_app(&[p(100, 1, "herdr.exe")], 100),
            Some(ForegroundApp::Herdr)
        );
    }

    #[test]
    fn foreground_name_breaks_depth_ties_by_pid() {
        let procs = vec![p(100, 1, "sh"), p(200, 100, "a"), p(201, 100, "b")];
        assert_eq!(foreground_name(&procs, 100).as_deref(), Some("b"));
    }

    #[test]
    fn cmder_cursor_agent_is_found_before_its_mcp_children() {
        use std::collections::HashMap;
        use std::path::PathBuf;

        let procs = vec![
            p(100, 1, "cmd.exe"),
            p(200, 100, "powershell.exe"),
            p(300, 200, "node.exe"),
            p(400, 300, "cmd.exe"),
            p(500, 400, "codex.exe"),
        ];
        let detected = detect_foreground_agent_with(
            &procs,
            100,
            |pid| match pid {
                300 => Some(PathBuf::from(
                    r"C:\Users\me\AppData\Local\cursor-agent\versions\current\node.exe",
                )),
                500 => Some(PathBuf::from(r"C:\tools\codex.exe")),
                _ => None,
            },
            &HashMap::new(),
        );

        assert_eq!(
            detected.as_ref().map(|(agent, _)| *agent),
            Some(CLIAgent::Cursor),
            "the nearest agent owns the pane; a nested MCP command does not"
        );
    }

    /// The curl installer's `qoder` is a `qoder.cmd` that hands off to a
    /// PowerShell dispatcher, which starts the native CLI; the CLI's own shell
    /// tool runs below it.
    #[test]
    fn qoder_is_found_below_its_powershell_dispatcher() {
        let procs = vec![
            p(100, 1, "cmd.exe"),
            p(200, 100, "powershell.exe"),
            p(300, 200, "qodercli.exe"),
            p(400, 300, "bash.exe"),
        ];
        assert_eq!(
            detect_foreground_agent_with(&procs, 100, |_| None, &Default::default())
                .map(|(agent, _)| agent),
            Some(CLIAgent::QoderCLI)
        );
    }

    #[test]
    fn cmder_codex_native_child_is_detected() {
        use std::collections::HashMap;
        use std::path::PathBuf;

        let procs = vec![
            p(100, 1, "cmd.exe"),
            p(200, 100, "node.exe"),
            p(300, 200, "codex.exe"),
            p(400, 300, "codex-code-mode-host.exe"),
        ];
        let detected = detect_foreground_agent_with(
            &procs,
            100,
            |pid| {
                (pid == 300).then(|| {
                    PathBuf::from(
                        r"C:\Users\me\AppData\Roaming\npm\node_modules\@openai\codex\vendor\codex.exe",
                    )
                })
            },
            &HashMap::new(),
        );

        assert_eq!(
            detected.as_ref().map(|(agent, _)| *agent),
            Some(CLIAgent::Codex)
        );
    }

    #[test]
    fn pane_local_codex_launcher_is_transparent_to_the_bounded_agent_scan() {
        let procs = vec![
            p(100, 1, "powershell.exe"),
            p(200, 100, "codex.exe"),
            p(300, 200, "powershell.exe"),
            p(400, 300, "node.exe"),
            p(500, 400, "codex.exe"),
            p(600, 500, "cmd.exe"),
        ];
        let detected = detect_agent_process_with(
            &procs,
            100,
            |pid| match pid {
                200 => Some(r"C:\temp\pane\hitty-agent-bin\codex.exe".into()),
                500 => Some(r"C:\tools\codex.exe".into()),
                _ => None,
            },
            &Default::default(),
        );
        assert_eq!(detected, Some((500, CLIAgent::Codex)));
    }

    #[test]
    fn agent_input_ignores_piped_mcp_and_detects_nested_console_editor() {
        let mut procs = vec![
            p(100, 1, "cmd.exe"),
            p(200, 100, "node.exe"),
            p(300, 200, "codex.exe"),
            p(400, 300, "node.exe"),
            p(500, 400, "mcp.exe"),
        ];
        assert!(!agent_input_suspended_with(&procs, 300, |_| false));
        procs.extend([
            p(600, 300, "cmd.exe"),
            p(700, 600, "cmd.exe"),
            p(800, 700, "vim.exe"),
        ]);
        assert!(agent_input_suspended_with(&procs, 300, |pid| pid == 800));
        // A child with a different console must not take this pane's keys.
        assert!(!agent_input_suspended_with(&procs, 300, |pid| pid == 999));
        procs.retain(|p| p.pid < 600);
        assert!(!agent_input_suspended_with(&procs, 300, |pid| pid == 800));
        assert_eq!(
            detect_foreground_agent_with(&procs, 100, |_| None, &Default::default()),
            Some((CLIAgent::Codex, Vec::new()))
        );
    }

    #[test]
    fn a_node_under_a_user_named_claude_is_not_the_agent() {
        use std::collections::HashMap;
        use std::path::PathBuf;

        let procs = vec![p(100, 1, "cmd.exe"), p(200, 100, "node.exe")];
        let detected = detect_foreground_agent_with(
            &procs,
            100,
            |pid| {
                (pid == 200).then(|| PathBuf::from(r"C:\Users\claude\AppData\Local\fnm\node.exe"))
            },
            &HashMap::new(),
        );
        assert_eq!(
            detected, None,
            "a home-directory name is not an install prefix"
        );
    }

    #[test]
    fn unreadable_ssh_argv_does_not_invent_a_hop() {
        let procs = vec![
            p(100, 1, "cmd.exe"),
            p(200, 100, "ssh.exe"),
            p(999, 1, "explorer.exe"),
        ];
        assert!(detect_foreground_ssh_with(&procs, 100, |_| None, |_| true).is_none());
    }

    #[test]
    fn ssh_argv_names_the_destination_when_toolhelp_cannot() {
        let procs = vec![p(100, 1, "powershell.exe"), p(200, 100, "ssh.exe")];
        let ctx = detect_foreground_ssh_with(
            &procs,
            100,
            |pid| {
                (pid == 200).then(|| {
                    vec![
                        r"C:\Windows\System32\OpenSSH\ssh.exe".into(),
                        "user@devbox".into(),
                    ]
                })
            },
            |_| true,
        )
        .expect("parsed hop");
        assert_eq!(ctx.target, "user@devbox");
    }

    #[test]
    fn piped_ssh_does_not_take_over_the_agent_pane() {
        let procs = vec![
            p(100, 1, "cmd.exe"),
            p(200, 100, "agy.exe"),
            p(300, 200, "powershell.exe"),
            p(400, 300, "ssh.exe"),
        ];
        let argv = |_| Some(vec!["ssh.exe".into(), "-T".into(), "dev".into()]);
        assert!(detect_foreground_ssh_with(&procs, 100, argv, |_| false).is_none());
    }

    #[test]
    fn git_and_ssh_agent_are_not_hops() {
        let git = vec![p(100, 1, "cmd.exe"), p(200, 100, "git.exe")];
        assert!(detect_foreground_ssh_with(&git, 100, |_| None, |_| true).is_none());

        let agent = vec![p(100, 1, "cmd.exe"), p(200, 100, "ssh-agent.exe")];
        assert!(detect_foreground_ssh_with(&agent, 100, |_| None, |_| true).is_none());
    }

    #[test]
    fn a_remote_command_on_ssh_is_not_an_interactive_hop() {
        let procs = vec![p(100, 1, "cmd.exe"), p(200, 100, "ssh.exe")];
        assert!(
            detect_foreground_ssh_with(
                &procs,
                100,
                |pid| { (pid == 200).then(|| vec!["ssh.exe".into(), "dev".into(), "htop".into()]) },
                |_| true
            )
            .is_none(),
            "ssh host cmd is not a login hop; the local cwd still belongs here"
        );
    }

    #[test]
    fn split_command_line_keeps_the_host_and_drops_quotes() {
        assert_eq!(
            split_command_line(r#"ssh -p 22 user@dev"#),
            vec!["ssh", "-p", "22", "user@dev"]
        );
        assert_eq!(
            split_command_line(r#"ssh -F "C:\Program Files\config" box"#),
            vec!["ssh", "-F", r"C:\Program Files\config", "box"]
        );
    }

    #[test]
    fn path_is_under_respects_component_boundaries_and_case() {
        use std::path::Path;
        let dir = Path::new(r"C:\Users\me\Apps\hitty");
        assert!(path_is_under(
            Path::new(r"C:\Users\me\Apps\hitty\OpenConsole.exe"),
            dir
        ));
        assert!(path_is_under(
            Path::new(r"c:\users\me\apps\HITTY\server\hitty-server"),
            dir
        ));
        assert!(!path_is_under(
            Path::new(r"C:\Users\me\Apps\hitty-two\a.exe"),
            dir
        ));
        assert!(!path_is_under(Path::new(r"C:\Users\me\Apps\hitty"), dir));
        assert!(path_is_under(
            Path::new(r"C:\Users\me\Apps\hitty\x.exe"),
            Path::new(r"C:\Users\me\Apps\hitty\"),
        ));
        assert!(!path_is_under(Path::new(r"C:\anything"), Path::new("")));
    }

    #[test]
    fn creation_time_of_this_process_is_in_the_past() {
        let started = creation_time(std::process::id()).expect("own process is queryable");
        assert!(started <= std::time::SystemTime::now());
    }

    #[test]
    fn exe_name_reads_up_to_the_nul() {
        let mut raw = [0u16; 260];
        for (i, c) in "cmd.exe".encode_utf16().enumerate() {
            raw[i] = c;
        }
        assert_eq!(exe_name(&raw), "cmd.exe");
    }

    #[test]
    fn system_process_information_layout_and_private_working_set() {
        assert_eq!(
            std::mem::offset_of!(SystemProcessInformation, working_set_private_size),
            8
        );
        let expected_pid_offset = if cfg!(target_pointer_width = "64") {
            80
        } else {
            68
        };
        assert_eq!(
            std::mem::offset_of!(SystemProcessInformation, unique_process_id),
            expected_pid_offset
        );
        let mem = private_working_sets();
        let own = mem
            .get(&std::process::id())
            .copied()
            .expect("current process should have Private Working Set entry");
        assert!(own > 0, "expected positive Private Working Set, got {own}");
    }
}
