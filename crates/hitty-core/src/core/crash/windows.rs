//! Best-effort SEH evidence; never resume execution after a fatal exception.
use std::fs::File;
use std::io::{Cursor, Write as _};
use std::os::windows::io::AsRawHandle as _;
use std::path::Path;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use windows_sys::Win32::Foundation::EXCEPTION_STACK_OVERFLOW;
use windows_sys::Win32::Storage::FileSystem::{GetFileSizeEx, WriteFile};
use windows_sys::Win32::System::Diagnostics::Debug::{
    AddVectoredExceptionHandler, EXCEPTION_CONTINUE_SEARCH, EXCEPTION_POINTERS, EXCEPTION_RECORD,
    LPTOP_LEVEL_EXCEPTION_FILTER, SetUnhandledExceptionFilter,
};
use windows_sys::Win32::System::IO::{OVERLAPPED, OVERLAPPED_0, OVERLAPPED_0_0};
use windows_sys::Win32::System::LibraryLoader::{
    GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
    GetModuleFileNameW, GetModuleHandleExW,
};
use windows_sys::Win32::System::Threading::GetCurrentThreadId;

struct Reporter {
    file: File,
    header: String,
}

static REPORTER: OnceLock<Reporter> = OnceLock::new();
static PREVIOUS: OnceLock<LPTOP_LEVEL_EXCEPTION_FILTER> = OnceLock::new();
static RECORDED: AtomicBool = AtomicBool::new(false);

pub(super) fn install(role: &str, path: &Path) {
    // Keep existing evidence unchanged until another failure actually occurs.
    // Generic write access also permits truncation at the existing size cap.
    let Ok(file) = File::options()
        .create(true)
        .write(true)
        .truncate(false)
        .open(path)
    else {
        return;
    };
    let _ = REPORTER.set(Reporter {
        file,
        header: format!(
            "{} v{} windows/{} pid {}",
            role,
            env!("CARGO_PKG_VERSION"),
            std::env::consts::ARCH,
            std::process::id(),
        ),
    });
    // SAFETY: Both callbacks use the Windows ABI and live for the process.
    unsafe {
        let _ = PREVIOUS.set(SetUnhandledExceptionFilter(Some(unhandled)));
        AddVectoredExceptionHandler(1, Some(stack_overflow));
    }
}

unsafe extern "system" fn unhandled(info: *const EXCEPTION_POINTERS) -> i32 {
    // SAFETY: Windows owns valid exception pointers for the callback's duration.
    unsafe {
        if let Some(info) = info.as_ref()
            && let Some(exception) = info.ExceptionRecord.as_ref()
        {
            record(exception);
        }
        if let Some(Some(previous)) = PREVIOUS.get() {
            return previous(info);
        }
    }
    EXCEPTION_CONTINUE_SEARCH
}

unsafe extern "system" fn stack_overflow(info: *mut EXCEPTION_POINTERS) -> i32 {
    // Observe only stack exhaustion here. Handled SEH exceptions (including
    // ordinary Rust unwinding) must not be mistaken for native crashes.
    // SAFETY: Windows owns these pointers for the callback's duration.
    unsafe {
        if let Some(info) = info.as_ref()
            && let Some(exception) = info.ExceptionRecord.as_ref()
            && exception.ExceptionCode == EXCEPTION_STACK_OVERFLOW
        {
            record(exception);
        }
    }
    EXCEPTION_CONTINUE_SEARCH
}

fn record(exception: &EXCEPTION_RECORD) {
    let Some(reporter) = REPORTER.get() else {
        return;
    };
    if RECORDED.swap(true, Ordering::Relaxed) {
        return;
    }
    // The faulting thread may have exhausted its stack or damaged the heap.
    // Keep our buffer small; do not allocate, symbolize a backtrace, or lock.
    let mut buffer = [0u8; 2048];
    let mut output = Cursor::new(buffer.as_mut_slice());
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    // SAFETY: GetCurrentThreadId takes no arguments and cannot fail.
    let thread = unsafe { GetCurrentThreadId() };
    let _ = writeln!(
        output,
        "\n=== unix {seconds} {} thread {thread}\nWindows exception {:#010x} at {:p}",
        reporter.header, exception.ExceptionCode as u32, exception.ExceptionAddress,
    );
    let mut module = std::ptr::null_mut();
    // SAFETY: FROM_ADDRESS treats the pointer as an address, not a string.
    // UNCHANGED_REFCOUNT keeps the loaded module's ownership untouched.
    unsafe {
        if GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            exception.ExceptionAddress.cast(),
            &mut module,
        ) != 0
        {
            let mut name = [0u16; 260];
            let length = GetModuleFileNameW(module, name.as_mut_ptr(), name.len() as u32) as usize;
            let name = &name[..length.min(name.len())];
            let start = name
                .iter()
                .rposition(|c| *c == b'\\' as u16 || *c == b'/' as u16)
                .map_or(0, |index| index + 1);
            let _ = write!(output, "module=");
            for ch in char::decode_utf16(name[start..].iter().copied()) {
                let _ = write!(output, "{}", ch.unwrap_or(char::REPLACEMENT_CHARACTER));
            }
            let offset = (exception.ExceptionAddress as usize).saturating_sub(module as usize);
            let _ = writeln!(output, " base={module:p} offset={offset:#x}");
        }
    }
    // For access violations these include the operation and faulting address.
    let count = (exception.NumberParameters as usize).min(exception.ExceptionInformation.len());
    let _ = write!(output, "parameters:");
    for parameter in &exception.ExceptionInformation[..count] {
        let _ = write!(output, " {parameter:#x}");
    }
    let _ = writeln!(output);
    let length = output.position() as u32;
    let mut written = 0;
    let handle = reporter.file.as_raw_handle();
    let mut size = 0;
    // All-ones offsets mean append, even on a synchronous handle; another
    // process or the panic hook can have written since this handle was opened.
    let mut append = OVERLAPPED {
        Internal: 0,
        InternalHigh: 0,
        Anonymous: OVERLAPPED_0 {
            Anonymous: OVERLAPPED_0_0 {
                Offset: u32::MAX,
                OffsetHigh: u32::MAX,
            },
        },
        hEvent: std::ptr::null_mut(),
    };
    // SAFETY: The synchronous handle remains open for the process lifetime;
    // the initialized buffer covers length bytes. Use one direct, synchronous
    // OS write so neither the logger nor its locks are needed during a crash.
    unsafe {
        if GetFileSizeEx(handle, &mut size) != 0 && size > super::MAX_BYTES as i64 {
            let _ = reporter.file.set_len(0);
        }
        WriteFile(handle, buffer.as_ptr(), length, &mut written, &mut append);
    }
}
