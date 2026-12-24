//! Doing things: launching, revealing, copying, switching windows, power actions.

use crate::items::SysCmd;
use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::IDataObject;
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::Memory::*;
use windows::Win32::System::Ole::{DROPEFFECT_COPY, DROPEFFECT_LINK, DROPEFFECT_MOVE};
use windows::Win32::System::Power::SetSuspendState;
use windows::Win32::System::Shutdown::LockWorkStation;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

/// Launch without blocking the UI thread. ShellExecute returns only once the
/// target has started (Steam's shortcut takes seconds), so it runs on its own
/// thread; Windows shows its own error if the target can't be opened.
/// Call it while Heimdall still has the foreground, before hiding.
pub fn open_async(target: &str, admin: bool) {
    let t = target.to_string();
    run_async(Box::new(move || {
        if !open(&t, admin) {
            crate::log(format!("open failed: {t}"));
        }
    }));
}

type Task = Box<dyn FnOnce() + Send>;

/// Run shell work on the launcher thread, after handing our foreground rights
/// to whatever it opens: once our window hides we lose them, and the new
/// window would open behind (or not come forward at all).
fn run_async(task: Task) {
    use std::sync::mpsc::{channel, Sender};
    use std::sync::{Mutex, OnceLock};
    static LAUNCHER: OnceLock<Mutex<Sender<Task>>> = OnceLock::new();
    unsafe { windows::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow(u32::MAX).ok() };
    let tx = LAUNCHER.get_or_init(|| {
        let (tx, rx) = channel::<Task>();
        std::thread::Builder::new()
            .name("launch".into())
            .spawn(move || {
                use windows::Win32::System::Com::*;
                unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE).ok().ok() };
                for task in rx {
                    task();
                }
            })
            .ok();
        Mutex::new(tx)
    });
    if let Err(e) = tx.lock().unwrap().send(task) {
        (e.0)();
    }
}

/// Start an app's uninstaller without blocking the UI thread.
pub fn uninstall_async(u: crate::uninstall::Uninstall) {
    run_async(Box::new(move || {
        if !crate::uninstall::run(&u) {
            crate::log(format!("uninstall didn't start: {} ({} {})", u.name, u.target, u.args));
        }
    }));
}

/// Open Explorer with the item selected, brought to the front.
pub fn reveal_async(path: &str) {
    let p = path.to_string();
    run_async(Box::new(move || {
        // explorer.exe /select both opens the folder and takes the foreground
        // rights we just handed over; fall back to the shell API.
        let args = format!("/select,\"{p}\"");
        let r = unsafe { ShellExecuteW(None, w!("open"), w!("explorer.exe"), &HSTRING::from(args), PCWSTR::null(), SW_SHOWNORMAL) };
        if r.0 as usize <= 32 {
            crate::log(format!("reveal via explorer.exe failed: {p}"));
            reveal(&p);
        }
    }));
}

pub fn open(target: &str, admin: bool) -> bool {
    let verb = if admin { w!("runas") } else { w!("open") };
    let r = unsafe { ShellExecuteW(None, verb, &HSTRING::from(target), PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL) };
    r.0 as usize > 32
}

/// Open Explorer with the item selected.
pub fn reveal(path: &str) {
    unsafe {
        let pidl = ILCreateFromPathW(&HSTRING::from(path));
        if pidl.is_null() {
            return;
        }
        SHOpenFolderAndSelectItems(pidl, None, 0).ok();
        ILFree(Some(pidl));
    }
}

pub fn copy_text(hwnd: HWND, s: &str) {
    let wide: Vec<u16> = s.encode_utf16().chain(Some(0)).collect();
    unsafe {
        if OpenClipboard(Some(hwnd)).is_err() {
            return;
        }
        EmptyClipboard().ok();
        if let Ok(h) = GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2) {
            let p = GlobalLock(h) as *mut u16;
            if !p.is_null() {
                std::ptr::copy_nonoverlapping(wide.as_ptr(), p, wide.len());
                GlobalUnlock(h).ok();
                // CF_UNICODETEXT; the clipboard owns the memory after this.
                SetClipboardData(13, Some(HANDLE(h.0))).ok();
            }
        }
        CloseClipboard().ok();
    }
}

pub fn clipboard_text(hwnd: HWND) -> Option<String> {
    unsafe {
        OpenClipboard(Some(hwnd)).ok()?;
        let r = (|| {
            let h = GetClipboardData(13).ok()?;
            let p = GlobalLock(HGLOBAL(h.0)) as *const u16;
            if p.is_null() {
                return None;
            }
            let mut n = 0;
            while *p.add(n) != 0 {
                n += 1;
            }
            let s = String::from_utf16_lossy(std::slice::from_raw_parts(p, n));
            GlobalUnlock(HGLOBAL(h.0)).ok();
            Some(s)
        })();
        CloseClipboard().ok();
        r
    }
}

pub fn switch_to(hwnd: isize) {
    let h = HWND(hwnd as *mut _);
    unsafe {
        if IsIconic(h).as_bool() {
            ShowWindow(h, SW_RESTORE).ok().ok();
        }
        SetForegroundWindow(h).ok().ok();
    }
}

/// Can this PC hibernate? It's turned off on many, and then the command
/// would just sleep or do nothing, so it isn't offered.
pub fn can_hibernate() -> bool {
    use windows::Win32::System::Power::{GetPwrCapabilities, SYSTEM_POWER_CAPABILITIES};
    static CAN: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *CAN.get_or_init(|| {
        let mut caps = SYSTEM_POWER_CAPABILITIES::default();
        let ok = unsafe { GetPwrCapabilities(&mut caps) };
        ok && caps.SystemS4 && caps.HiberFilePresent
    })
}

pub fn system(cmd: SysCmd, hwnd: HWND) {
    let shutdown = |args: &str| {
        unsafe { ShellExecuteW(None, w!("open"), w!("shutdown.exe"), &HSTRING::from(args), PCWSTR::null(), SW_HIDE) };
    };
    unsafe {
        match cmd {
            SysCmd::Lock => {
                LockWorkStation().ok();
            }
            SysCmd::Sleep => {
                SetSuspendState(false, false, false);
            }
            SysCmd::Hibernate => {
                SetSuspendState(true, false, false);
            }
            SysCmd::Restart => shutdown("/r /t 0"),
            SysCmd::Shutdown => shutdown("/s /t 0"),
            SysCmd::SignOut => shutdown("/l"),
            SysCmd::EmptyBin => {
                SHEmptyRecycleBinW(Some(hwnd), PCWSTR::null(), 0).ok();
            }
            SysCmd::Settings => {
                open("ms-settings:", false);
            }
        }
    }
}

/// Drag a file out of Heimdall into any app (Explorer, browsers, chat apps).
pub fn drag(hwnd: HWND, path: &str) -> bool {
    unsafe {
        let Ok(item) = SHCreateItemFromParsingName::<_, _, IShellItem>(&HSTRING::from(path), None) else {
            return false;
        };
        let Ok(data) = item.BindToHandler::<_, IDataObject>(None, &BHID_DataObject) else {
            return false;
        };
        SHDoDragDrop(Some(hwnd), &data, None, DROPEFFECT_COPY | DROPEFFECT_LINK | DROPEFFECT_MOVE).is_ok()
    }
}

pub fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Open Windows Terminal (or PowerShell) in a folder.
pub fn terminal_async(dir: &str) {
    // A trailing backslash would escape the closing quote: "C:\" -> "C:\."
    let mut d = dir.to_string();
    if d.ends_with('\\') {
        d.push('.');
    }
    run_async(Box::new(move || {
        let args = format!("-d \"{d}\"");
        let r = unsafe { ShellExecuteW(None, w!("open"), w!("wt.exe"), &HSTRING::from(args), PCWSTR::null(), SW_SHOWNORMAL) };
        if r.0 as usize <= 32 {
            unsafe { ShellExecuteW(None, w!("open"), w!("powershell.exe"), PCWSTR::null(), &HSTRING::from(d.as_str()), SW_SHOWNORMAL) };
        }
    }));
}

/// Put the file itself on the clipboard, to paste in Explorer or a chat app.
pub fn copy_file(path: &str) -> bool {
    use windows::Win32::System::Ole::{OleFlushClipboard, OleSetClipboard};
    unsafe {
        let Ok(item) = SHCreateItemFromParsingName::<_, _, IShellItem>(&HSTRING::from(path), None) else {
            return false;
        };
        let Ok(data) = item.BindToHandler::<_, IDataObject>(None, &BHID_DataObject) else {
            return false;
        };
        OleSetClipboard(&data).is_ok() && OleFlushClipboard().is_ok()
    }
}

/// End the program that owns a window.
pub fn kill_window_process(hwnd: isize) -> bool {
    use windows::Win32::System::Threading::{OpenProcess, TerminateProcess, PROCESS_TERMINATE};
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(HWND(hwnd as *mut _), Some(&mut pid));
        if pid == 0 || pid == std::process::id() {
            return false;
        }
        let Ok(h) = OpenProcess(PROCESS_TERMINATE, false, pid) else { return false };
        let ok = TerminateProcess(h, 1).is_ok();
        CloseHandle(h).ok();
        ok
    }
}
