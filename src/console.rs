//! Console handling for a windowless Windows binary.
//!
//! The GUI is linked with `windows_subsystem = "windows"` (see `main.rs`), so Windows never allocates
//! a terminal for it: launching the app opens only the collage window, and there is no terminal whose
//! closure could take the GUI down with it. This program never *creates* a console window.
//!
//! A windowless process also starts with no stdout/stderr, so the modes that print — `--debug`,
//! `--export`, and `--help`/`--version` — attach to the console the app was started *from*, when
//! there is one. Started from cmd/PowerShell, their output lands in that terminal; started from
//! Explorer, it simply goes nowhere. Explicit redirection (pipes, `> file`) is always respected:
//! if the launcher gave the process handles, they are left alone.

/// Attach to the launching console so log output becomes visible there.
///
/// # What it does
/// Does nothing unless `wanted` is set and the process has no stdout/stderr of its own. On Windows
/// it then attaches to the parent's console with `AttachConsole(ATTACH_PARENT_PROCESS)` — it never
/// allocates one — and rebinds stdout/stderr to `CONOUT$` so `println!`/`eprintln!` land there.
///
/// # How to use
/// ```ignore
/// console::attach(console_worthy); // before clap and before logging
/// ```
///
/// # Output
/// On non-Windows targets this is a no-op: a console is always available there.
pub fn attach(wanted: bool) {
    #[cfg(not(windows))]
    {
        let _ = wanted;
    }
    #[cfg(windows)]
    {
        imp::attach(wanted);
    }
}

#[cfg(windows)]
mod imp {
    use std::ffi::c_void;
    use std::fs::OpenOptions;
    use std::os::windows::io::AsRawHandle;

    /// `AttachConsole` argument meaning "the console of the parent process".
    const ATTACH_PARENT_PROCESS: u32 = u32::MAX;

    // Standard handle ids, as their unsigned `DWORD` bit patterns.
    const STD_OUTPUT_HANDLE: u32 = -11i32 as u32;
    const STD_ERROR_HANDLE: u32 = -12i32 as u32;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn AttachConsole(process_id: u32) -> i32;
        fn GetStdHandle(std_handle: u32) -> *mut c_void;
        fn SetStdHandle(std_handle: u32, handle: *mut c_void) -> i32;
    }

    pub(super) fn attach(wanted: bool) {
        if !wanted {
            return;
        }

        // SAFETY: plain Win32 calls with constant arguments; the file handles outlive the block
        // because they are leaked deliberately below.
        unsafe {
            // A launcher that set up redirection (pipes, `> log.txt`) already gave us handles: use
            // them, and never replace them with a console.
            if !GetStdHandle(STD_ERROR_HANDLE).is_null() {
                return;
            }

            // No console in the parent (started from Explorer, a service, …) — nothing to attach to,
            // and creating one is deliberately not an option: the app must stay windowless.
            if AttachConsole(ATTACH_PARENT_PROCESS) == 0 {
                return;
            }

            // The console exists, but the process handles are still null: point them at it.
            let stdout = OpenOptions::new().write(true).open("CONOUT$");
            let stderr = OpenOptions::new().write(true).open("CONOUT$");
            if let (Ok(stdout), Ok(stderr)) = (stdout, stderr) {
                // `File::as_raw_handle` already yields a `*mut c_void`, which is what these take.
                SetStdHandle(STD_OUTPUT_HANDLE, stdout.as_raw_handle());
                SetStdHandle(STD_ERROR_HANDLE, stderr.as_raw_handle());
                // Keep the handles open for the life of the process: closing them would pull the
                // console handles out from under std's stdout/stderr.
                std::mem::forget(stdout);
                std::mem::forget(stderr);
            }
        }
    }
}
