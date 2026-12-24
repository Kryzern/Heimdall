//! Finding the uninstaller that belongs to an app. Windows doesn't link Start
//! menu entries to the installed-programs list, so they're matched by Steam id,
//! name, or where the files are. No match means no Uninstall button.

use windows::core::{HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Registry::*;

#[derive(Clone, Debug, PartialEq)]
pub struct Uninstall {
    /// What gets removed, as Windows lists it: shown before anything runs.
    pub name: String,
    pub target: String,
    pub args: String,
}

/// One program in the registry's installed-programs list.
#[derive(Clone, Debug, Default)]
pub struct Entry {
    pub name: String,
    pub location: String,
    pub icon: String,
    pub command: String,
}

fn read_string(key: HKEY, sub: &HSTRING, value: &str) -> String {
    let value = HSTRING::from(value);
    let mut size = 0u32;
    unsafe {
        if RegGetValueW(key, sub, &value, RRF_RT_REG_SZ, None, None, Some(&mut size)) != ERROR_SUCCESS {
            return String::new();
        }
        let mut buf = vec![0u16; size as usize / 2 + 1];
        size = (buf.len() * 2) as u32;
        if RegGetValueW(key, sub, &value, RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr() as *mut _), Some(&mut size)) != ERROR_SUCCESS {
            return String::new();
        }
        let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..n]).trim().to_string()
    }
}

fn is_set(key: HKEY, sub: &HSTRING, value: &str) -> bool {
    let (mut data, mut size) = (0u32, 4u32);
    let r = unsafe {
        RegGetValueW(key, sub, &HSTRING::from(value), RRF_RT_REG_DWORD, None, Some(&mut data as *mut _ as *mut _), Some(&mut size))
    };
    r == ERROR_SUCCESS && data == 1
}

/// Every program Windows would list under Installed apps.
pub fn entries() -> Vec<Entry> {
    const LIST: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall";
    const LIST32: &str = r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall";
    let mut out = Vec::new();
    for (root, path) in [(HKEY_CURRENT_USER, LIST), (HKEY_LOCAL_MACHINE, LIST), (HKEY_LOCAL_MACHINE, LIST32)] {
        unsafe {
            let mut key = HKEY::default();
            if RegOpenKeyExW(root, &HSTRING::from(path), None, KEY_READ, &mut key) != ERROR_SUCCESS {
                continue;
            }
            for i in 0.. {
                let mut buf = [0u16; 256];
                let mut n = buf.len() as u32;
                if RegEnumKeyExW(key, i, Some(PWSTR(buf.as_mut_ptr())), &mut n, None, None, None, None) != ERROR_SUCCESS {
                    break;
                }
                let sub = HSTRING::from_wide(&buf[..n as usize]);
                let e = Entry {
                    name: read_string(key, &sub, "DisplayName"),
                    location: read_string(key, &sub, "InstallLocation"),
                    icon: read_string(key, &sub, "DisplayIcon"),
                    command: read_string(key, &sub, "UninstallString"),
                };
                if e.name.is_empty() || e.command.is_empty() || is_set(key, &sub, "SystemComponent") || is_set(key, &sub, "NoRemove") {
                    continue;
                }
                out.push(e);
            }
            RegCloseKey(key).ok().ok();
        }
    }
    out
}

/// Split an uninstall command into program and arguments. Paths with spaces
/// often come without quotes.
fn split_command(cmd: &str) -> (String, String) {
    let cmd = cmd.trim();
    if let Some((exe, args)) = cmd.strip_prefix('"').and_then(|r| r.split_once('"')) {
        return (exe.to_string(), args.trim().to_string());
    }
    let lower = cmd.to_ascii_lowercase();
    let end = lower
        .match_indices(".exe")
        .map(|(i, _)| i + 4)
        .find(|&i| i == cmd.len() || cmd[i..].starts_with(' '))
        .or_else(|| cmd.find(' '))
        .unwrap_or(cmd.len());
    (cmd[..end].to_string(), cmd[end..].trim().to_string())
}

fn to_uninstall(e: &Entry) -> Uninstall {
    let (target, mut args) = split_command(&e.command);
    // /I opens a change-or-repair dialog; /X is the uninstall it stands for.
    if target.to_ascii_lowercase().ends_with("msiexec.exe") && args.get(..3).is_some_and(|a| a.eq_ignore_ascii_case("/i{")) {
        args.replace_range(..2, "/X");
    }
    // Some list themselves as "Uninstall Something".
    let name = e.name.strip_prefix("Uninstall ").unwrap_or(&e.name).to_string();
    Uninstall { name, target, args }
}

/// "Microsoft Visual Studio Code (User)" -> "visual studio code": no maker,
/// version or edition, so it compares with the Start menu's name.
fn plain(name: &str) -> String {
    let lower = name.to_lowercase();
    let base = lower.split('(').next().unwrap_or("");
    let words: Vec<&str> = base
        .split_whitespace()
        .filter(|w| {
            let v = w.strip_prefix('v').unwrap_or(w);
            !v.starts_with(|c: char| c.is_ascii_digit()) && !matches!(*w, "-" | "version" | "x64" | "x86")
        })
        .collect();
    let s = words.join(" ");
    let s = s.strip_prefix("uninstall ").unwrap_or(&s);
    ["microsoft ", "mozilla "].iter().find_map(|p| s.strip_prefix(p)).unwrap_or(s).to_string()
}

fn folder(p: &str) -> String {
    p.trim().trim_matches('"').trim_end_matches('\\').to_lowercase()
}

/// Is `path` inside `dir`, when that's one program's own folder?
fn inside(path: &str, dir: &str) -> bool {
    let shared = ["program files", "program files (x86)", "programs", "windows", "system32", "local", "roaming", "programdata", "users"];
    let last = dir.rsplit('\\').next().unwrap_or("");
    dir.len() > 3 && !shared.contains(&last) && path.strip_prefix(dir).is_some_and(|r| r.starts_with('\\'))
}

/// The uninstaller for a Start menu app, or None when it isn't clear.
pub fn find(name: &str, id: &str, path: Option<&str>, all: &[Entry]) -> Option<Uninstall> {
    // Store apps: Windows' own page for the app has its Uninstall button.
    if let Some((family, _)) = id.split_once('!').filter(|(f, _)| f.contains('_') && !f.contains('\\')) {
        // This publisher id is Windows itself: Settings, Start and the like.
        return (!family.ends_with("_cw5n1h2txyewy")).then(|| Uninstall {
            name: name.to_string(),
            target: format!("ms-settings:appsfeatures-app?{family}"),
            args: String::new(),
        });
    }
    if let Some(game) = id.strip_prefix("steam://rungameid/") {
        let end = format!("steam://uninstall/{game}");
        return all.iter().find(|e| e.command.ends_with(&end)).map(to_uninstall);
    }
    let path = path.map(str::to_lowercase);
    let windir = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into()).to_lowercase();
    if path.as_deref().is_some_and(|p| p.starts_with(&format!("{windir}\\"))) {
        return None;
    }
    // Two versions of one program share a plain name: only a single hit counts.
    let want = plain(name);
    if !want.is_empty() {
        let mut same = all.iter().filter(|e| plain(&e.name) == want);
        if let (Some(e), None) = (same.next(), same.next()) {
            return Some(to_uninstall(e));
        }
    }
    let path = path?;
    let icon = |e: &&Entry| folder(e.icon.rsplit_once(',').map_or(e.icon.as_str(), |(p, _)| p)) == path;
    // Games list their launcher as uninstaller, so only a program that is an
    // uninstaller says whose folder it's in.
    let own_dir = |e: &Entry| {
        let exe = split_command(&e.command).0.to_lowercase();
        let (dir, file) = exe.rsplit_once('\\')?;
        file.contains("unins").then(|| dir.to_string())
    };
    all.iter()
        .find(icon)
        .or_else(|| {
            all.iter()
                .filter_map(|e| {
                    let loc = folder(&e.location);
                    let hit = [Some(loc), own_dir(e)].into_iter().flatten().filter(|d| inside(&path, d)).map(|d| d.len()).max()?;
                    Some((hit, e))
                })
                .max_by_key(|(n, _)| *n)
                .map(|(_, e)| e)
        })
        .map(to_uninstall)
}

/// Start an uninstaller. It shows its own window and asks for admin rights if
/// it needs them.
pub fn run(u: &Uninstall) -> bool {
    use windows::Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL};
    let r = unsafe {
        ShellExecuteW(None, windows::core::w!("open"), &HSTRING::from(&u.target), &HSTRING::from(&u.args), PCWSTR::null(), SW_SHOWNORMAL)
    };
    r.0 as usize > 32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(name: &str, location: &str, icon: &str, command: &str) -> Entry {
        Entry { name: name.into(), location: location.into(), icon: icon.into(), command: command.into() }
    }

    #[test]
    fn commands() {
        let s = |c: &str| split_command(c);
        assert_eq!(s(r#""C:\A B\un.exe" /x"#), (r"C:\A B\un.exe".into(), "/x".into()));
        assert_eq!(s(r"C:\Program Files\WinRAR\uninstall.exe"), (r"C:\Program Files\WinRAR\uninstall.exe".into(), "".into()));
        assert_eq!(s(r"C:\A B\Update.exe --uninstall"), (r"C:\A B\Update.exe".into(), "--uninstall".into()));
        let u = to_uninstall(&e("Node.js", "", "", "MsiExec.exe /I{89850E15}"));
        assert_eq!((u.target.as_str(), u.args.as_str()), ("MsiExec.exe", "/X{89850E15}"));
        assert_eq!(to_uninstall(&e("Uninstall Lunar Client", "", "", "a.exe")).name, "Lunar Client");
    }

    #[test]
    fn names() {
        assert_eq!(plain("Microsoft Visual Studio Code (User)"), "visual studio code");
        assert_eq!(plain("NVIDIA App 11.0.9.603"), "nvidia app");
        assert_eq!(plain("LocalSend version 1.18.2"), "localsend");
        assert_eq!(plain("Uninstall Lunar Client"), "lunar client");
    }

    #[test]
    fn matching() {
        let all = [
            e("Fortnite", r"D:\epic\Fortnite", r"D:\epic\Fortnite\F.exe,0", r#""C:\Epic\Launcher\EpicGamesLauncher.exe" "com.epicgames.launcher://x?action=uninstall""#),
            e("Balatro", r"D:\steam\Balatro", "", r#""C:\Steam\steam.exe" steam://uninstall/2379780"#),
            e("OBS", "", "", r#""C:\Program Files\obs-studio\uninstall.exe""#),
            e("Python 3.13.1 (64-bit)", "", "", "a.exe"),
            e("Python 3.14.7 (64-bit)", "", "", "b.exe"),
        ];
        let f = |n: &str, id: &str, p: Option<&str>| find(n, id, p, &all).map(|u| u.name);
        // The launchers aren't their games.
        assert_eq!(f("Epic Games Launcher", "x", Some(r"C:\Epic\Launcher\EpicGamesLauncher.exe")), None);
        assert_eq!(f("Steam", "x", Some(r"C:\Steam\steam.exe")), None);
        assert_eq!(f("Balatro", "steam://rungameid/2379780", None).as_deref(), Some("Balatro"));
        assert_eq!(f("Other", "steam://rungameid/780", None), None);
        assert_eq!(f("OBS Studio", "x", Some(r"C:\Program Files\obs-studio\bin\64bit\obs64.exe")).as_deref(), Some("OBS"));
        // Can't tell which Python: don't guess.
        assert_eq!(f("Python 3.14 (64-bit)", "x", Some(r"C:\Py\python.exe")), None);
        assert_eq!(f("Notepad", r"x", Some(r"C:\Windows\notepad.exe")), None);
        // Store apps go to their page in Windows Settings; Windows' own don't.
        let u = find("WhatsApp", "5319275A.WhatsAppDesktop_cv1g1gvanyjgm!App", None, &all).unwrap();
        assert_eq!(u.target, "ms-settings:appsfeatures-app?5319275A.WhatsAppDesktop_cv1g1gvanyjgm");
        assert_eq!(f("Settings", "windows.immersivecontrolpanel_cw5n1h2txyewy!x", None), None);
    }

    /// `cargo test -- --ignored --nocapture this_pc`: the matches on this PC.
    #[test]
    #[ignore]
    fn this_pc() {
        unsafe {
            windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED).ok().ok();
        }
        for a in crate::apps::enumerate() {
            println!("{} => {}", a.name, a.uninstall.map_or("-".into(), |u| format!("{} | {} {}", u.name, u.target, u.args)));
        }
    }
}
