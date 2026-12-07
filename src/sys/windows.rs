//! Windows services: registry, launch history, Recycle Bin, volumes, HTTP.

use std::{
    ffi::{c_void, OsStr, OsString},
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::{Path, PathBuf},
    ptr::{null, null_mut},
    time::Duration,
};

use windows_sys::Win32::{
    Foundation::{CloseHandle, ERROR_SUCCESS, FILETIME},
    Globalization::GetUserDefaultUILanguage,
    Networking::WinHttp::*,
    Storage::FileSystem::{GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW, GetVolumePathNameW},
    System::{
        Registry::*,
        Threading::{GetExitCodeProcess, WaitForSingleObject, INFINITE},
    },
    UI::{
        Shell::{
            SHEmptyRecycleBinW, SHQueryRecycleBinW, ShellExecuteExW, ShellExecuteW, SEE_MASK_NOASYNC,
            SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, SHERB_NOCONFIRMATION, SHERB_NOPROGRESSUI, SHERB_NOSOUND,
            SHQUERYRBINFO,
        },
        WindowsAndMessaging::SW_SHOWNORMAL,
    },
};

use super::Location;
use crate::{apps::App, apps::Uninstall, i18n::tr, util};

pub fn wide(text: impl AsRef<OsStr>) -> Vec<u16> {
    text.as_ref().encode_wide().chain(Some(0)).collect()
}

fn from_wide(buffer: &[u16]) -> String {
    let end = buffer.iter().position(|&c| c == 0).unwrap_or(buffer.len());
    OsString::from_wide(&buffer[..end]).to_string_lossy().into_owned()
}

fn env(key: &str) -> Option<PathBuf> {
    std::env::var_os(key).map(PathBuf::from)
}

pub fn prefers_vietnamese() -> bool {
    (unsafe { GetUserDefaultUILanguage() } & 0x3FF) == 0x2A
}

pub fn home() -> PathBuf {
    env("USERPROFILE").unwrap_or_else(|| PathBuf::from("C:\\Users\\Default"))
}

pub fn default_data_dir() -> PathBuf {
    env("LOCALAPPDATA")
        .unwrap_or_else(|| home().join("AppData").join("Local"))
        .join("RustSweep")
}

// ----- volumes ---------------------------------------------------------------

pub fn volume_root(path: &Path) -> PathBuf {
    let mut probe = path.to_path_buf();
    while !probe.exists() {
        if !probe.pop() {
            break;
        }
    }
    let mut buffer = [0u16; 512];
    let ok = unsafe { GetVolumePathNameW(wide(&probe).as_ptr(), buffer.as_mut_ptr(), buffer.len() as u32) };
    if ok != 0 {
        PathBuf::from(from_wide(&buffer))
    } else {
        path.components().take(2).collect()
    }
}

pub fn same_volume(a: &Path, b: &Path) -> bool {
    let a = volume_root(a).to_string_lossy().to_lowercase();
    let b = volume_root(b).to_string_lossy().to_lowercase();
    a == b
}

fn drives() -> Vec<(PathBuf, u32)> {
    let mask = unsafe { GetLogicalDrives() };
    (0..26u8)
        .filter(|i| mask & (1 << i) != 0)
        .map(|i| {
            let root = format!("{}:\\", (b'A' + i) as char);
            let kind = unsafe { GetDriveTypeW(wide(&root).as_ptr()) };
            (PathBuf::from(root), kind)
        })
        .collect()
}

const DRIVE_REMOVABLE: u32 = 2;
const DRIVE_FIXED: u32 = 3;

pub fn volume_roots() -> Vec<PathBuf> {
    drives()
        .into_iter()
        .filter(|(_, kind)| *kind == DRIVE_FIXED)
        .map(|(root, _)| root)
        .collect()
}

pub fn space(path: &Path) -> Option<(u64, u64)> {
    let (mut free, mut total) = (0u64, 0u64);
    let ok = unsafe { GetDiskFreeSpaceExW(wide(path).as_ptr(), &mut free, &mut total, null_mut()) };
    (ok != 0).then_some((total, free))
}

pub fn locations() -> Vec<Location> {
    let mut list = Vec::new();
    for (root, kind) in drives() {
        if kind != DRIVE_FIXED && kind != DRIVE_REMOVABLE {
            continue;
        }
        let Some((total, free)) = space(&root) else { continue };
        let mut name = [0u16; 261];
        let ok = unsafe {
            GetVolumeInformationW(wide(&root).as_ptr(), name.as_mut_ptr(), name.len() as u32, null_mut(), null_mut(), null_mut(), null_mut(), 0)
        };
        let mut label = if ok != 0 { from_wide(&name) } else { String::new() };
        if label.is_empty() {
            label = if kind == DRIVE_FIXED { tr!("Local Disk", "Ổ đĩa cục bộ").into() } else { tr!("Removable", "Ổ rời").into() };
        }
        let letter = root.to_string_lossy().trim_end_matches('\\').to_string();
        list.push(Location { label: format!("{label} ({letter})"), path: root, total, free });
    }
    let home = home();
    if let Some((total, free)) = space(&home) {
        list.push(Location { label: tr!("Your user folder", "Thư mục người dùng").into(), path: home, total, free });
    }
    list
}

// ----- Recycle Bin -------------------------------------------------------------

pub fn trash_size() -> Option<(u64, u64)> {
    let mut info: SHQUERYRBINFO = unsafe { std::mem::zeroed() };
    info.cbSize = std::mem::size_of::<SHQUERYRBINFO>() as u32;
    let result = unsafe { SHQueryRecycleBinW(null(), &mut info) };
    (result >= 0).then_some((info.i64Size as u64, info.i64NumItems as u64))
}

pub fn empty_trash() -> Result<(), String> {
    if trash_size().is_some_and(|(_, items)| items == 0) {
        return Ok(());
    }
    let result = unsafe { SHEmptyRecycleBinW(null_mut(), null(), SHERB_NOCONFIRMATION | SHERB_NOPROGRESSUI | SHERB_NOSOUND) };
    if result >= 0 { Ok(()) } else { Err(format!("SHEmptyRecycleBin 0x{result:08X}")) }
}

// ----- registry ------------------------------------------------------------------

struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        unsafe { RegCloseKey(self.0) };
    }
}

impl Key {
    fn open(root: HKEY, path: &str, flags: u32) -> Option<Key> {
        let mut key: HKEY = null_mut();
        let status = unsafe { RegOpenKeyExW(root, wide(path).as_ptr(), 0, KEY_READ | flags, &mut key) };
        (status == ERROR_SUCCESS).then_some(Key(key))
    }

    fn sub(&self, name: &str) -> Option<Key> {
        Key::open(self.0, name, 0)
    }

    fn subkeys(&self) -> Vec<String> {
        let mut names = Vec::new();
        let mut buffer = [0u16; 512];
        for index in 0.. {
            let mut len = buffer.len() as u32;
            let status = unsafe {
                RegEnumKeyExW(self.0, index, buffer.as_mut_ptr(), &mut len, null(), null_mut(), null_mut(), null_mut())
            };
            if status != ERROR_SUCCESS {
                break;
            }
            names.push(String::from_utf16_lossy(&buffer[..len as usize]));
        }
        names
    }

    fn raw(&self, name: &str) -> Option<(u32, Vec<u8>)> {
        let name = wide(name);
        let (mut kind, mut size) = (0u32, 0u32);
        let status = unsafe { RegQueryValueExW(self.0, name.as_ptr(), null(), &mut kind, null_mut(), &mut size) };
        if status != ERROR_SUCCESS || size > 1 << 20 {
            return None;
        }
        let mut data = vec![0u8; size as usize];
        let status = unsafe { RegQueryValueExW(self.0, name.as_ptr(), null(), &mut kind, data.as_mut_ptr(), &mut size) };
        if status != ERROR_SUCCESS {
            return None;
        }
        data.truncate(size as usize);
        Some((kind, data))
    }

    fn string(&self, name: &str) -> Option<String> {
        let (kind, data) = self.raw(name)?;
        if kind != REG_SZ && kind != REG_EXPAND_SZ {
            return None;
        }
        let units: Vec<u16> = data.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        let text = from_wide(&units).trim().to_string();
        let text = if kind == REG_EXPAND_SZ { expand(&text) } else { text };
        (!text.is_empty()).then_some(text)
    }

    fn dword(&self, name: &str) -> Option<u32> {
        let (kind, data) = self.raw(name)?;
        (kind == REG_DWORD && data.len() >= 4).then(|| u32::from_le_bytes([data[0], data[1], data[2], data[3]]))
    }

    fn written(&self) -> u64 {
        let mut time = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
        unsafe {
            RegQueryInfoKeyW(self.0, null_mut(), null_mut(), null(), null_mut(), null_mut(), null_mut(), null_mut(), null_mut(), null_mut(), null_mut(), &mut time)
        };
        filetime(((time.dwHighDateTime as u64) << 32) | time.dwLowDateTime as u64)
    }

    fn values(&self) -> Vec<(String, Vec<u8>)> {
        let mut list = Vec::new();
        let mut name = vec![0u16; 2048];
        let mut data = vec![0u8; 4096];
        for index in 0.. {
            let mut name_len = name.len() as u32;
            let mut data_len = data.len() as u32;
            let mut kind = 0u32;
            let status = unsafe {
                RegEnumValueW(self.0, index, name.as_mut_ptr(), &mut name_len, null(), &mut kind, data.as_mut_ptr(), &mut data_len)
            };
            if status == 259 {
                break; // ERROR_NO_MORE_ITEMS
            }
            if status != ERROR_SUCCESS {
                continue;
            }
            list.push((String::from_utf16_lossy(&name[..name_len as usize]), data[..data_len as usize].to_vec()));
        }
        list
    }
}

fn expand(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        match after.find('%') {
            Some(end) => {
                let name = &after[..end];
                match std::env::var(name) {
                    Ok(value) => out.push_str(&value),
                    Err(_) => {
                        out.push('%');
                        out.push_str(name);
                        out.push('%');
                    }
                }
                rest = &after[end + 1..];
            }
            None => {
                out.push('%');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// FILETIME (100 ns since 1601) to Unix seconds.
fn filetime(value: u64) -> u64 {
    (value / 10_000_000).saturating_sub(11_644_473_600)
}

// ----- installed apps ---------------------------------------------------------------

const UNINSTALL: &str = "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Uninstall";

/// Strip quotes and ",0" icon indexes: "\"C:\\x\\app.exe\",0" -> C:\x\app.exe
fn exe_path(value: &str) -> Option<PathBuf> {
    let value = value.trim();
    let path = if let Some(rest) = value.strip_prefix('"') {
        rest.split('"').next()?
    } else {
        let lower = value.to_lowercase();
        let end = lower.find(".exe").map(|i| i + 4).unwrap_or(value.len());
        &value[..end]
    };
    let path = path.split(',').next()?.trim();
    (!path.is_empty()).then(|| PathBuf::from(path))
}

fn usable_folder(path: &Path) -> bool {
    let lower = path.to_string_lossy().to_lowercase();
    let system = env("SystemRoot").map(|p| p.to_string_lossy().to_lowercase()).unwrap_or_else(|| "c:\\windows".into());
    path.is_absolute()
        && path.components().count() > 2
        && !lower.starts_with(&system)
        && !lower.contains("\\installer\\")
        && !lower.contains("\\package cache\\")
        && path.is_dir()
}

/// Launch history from UserAssist: (lowercase path, Unix seconds).
fn launch_history() -> (Vec<(String, u64)>, Vec<(String, u64)>) {
    let known = [
        ("{6D809377-6AF0-444B-8957-A3773F02200E}", env("ProgramW6432").or_else(|| env("ProgramFiles"))),
        ("{7C5A40EF-A0FB-4BFC-874A-C0F2E0B9FA8E}", env("ProgramFiles(x86)")),
        ("{F38BF404-1D43-42F2-9305-67DE0B28FC23}", env("SystemRoot")),
        ("{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}", env("SystemRoot").map(|p| p.join("System32"))),
        ("{D65231B0-B2F1-4857-A4CE-A8E7C6EA7D27}", env("SystemRoot").map(|p| p.join("SysWOW64"))),
        ("{F1B32785-6FBA-4FCF-9D55-7B8E7F157091}", env("LOCALAPPDATA")),
        ("{3EB685DB-65F9-4CF6-A03A-E3EF65729F3D}", env("APPDATA")),
        ("{5E6C858F-0E22-4760-9AFE-EA3317B67173}", env("USERPROFILE")),
        ("{0139D44E-6AFE-49F2-8690-3DAFCAE6FFB8}", env("ProgramData").map(|p| p.join("Microsoft\\Windows\\Start Menu\\Programs"))),
        ("{A77F5D77-2E2B-44C3-A6A2-ABA601054A51}", env("APPDATA").map(|p| p.join("Microsoft\\Windows\\Start Menu\\Programs"))),
        ("{9E3995AB-1F9C-4F13-B827-48B24B6C7174}", env("APPDATA").map(|p| p.join("Microsoft\\Internet Explorer\\Quick Launch\\User Pinned"))),
    ];
    let rot13 = |s: &str| -> String {
        s.chars()
            .map(|c| match c {
                'a'..='m' | 'A'..='M' => (c as u8 + 13) as char,
                'n'..='z' | 'N'..='Z' => (c as u8 - 13) as char,
                _ => c,
            })
            .collect()
    };
    let mut programs = Vec::new();
    let mut shortcuts = Vec::new();
    let base = "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\UserAssist";
    for (guid, list) in [
        ("{CEBFF5CD-ACE2-4F4F-9178-9926F41749EA}", &mut programs),
        ("{F4E57C4B-2036-45F0-A9AB-443BCFE33D9F}", &mut shortcuts),
    ] {
        let Some(key) = Key::open(HKEY_CURRENT_USER, &format!("{base}\\{guid}\\Count"), 0) else { continue };
        for (name, data) in key.values() {
            if data.len() < 68 {
                continue;
            }
            let time = u64::from_le_bytes(data[60..68].try_into().unwrap());
            if time == 0 {
                continue;
            }
            let mut path = rot13(&name);
            for (id, folder) in &known {
                if let (Some(rest), Some(folder)) = (path.strip_prefix(id), folder) {
                    path = format!("{}{rest}", folder.display());
                    break;
                }
            }
            list.push((path.to_lowercase(), filetime(time)));
        }
    }
    (programs, shortcuts)
}

fn read_apps(root: HKEY, flags: u32, hive: &str, apps: &mut Vec<App>) {
    let Some(list) = Key::open(root, UNINSTALL, flags) else { return };
    for name in list.subkeys() {
        let Some(key) = list.sub(&name) else { continue };
        let Some(display) = key.string("DisplayName") else { continue };
        if key.dword("SystemComponent") == Some(1) || key.string("ParentKeyName").is_some() {
            continue;
        }
        if let Some(kind) = key.string("ReleaseType") {
            if kind.contains("Update") || kind.contains("Hotfix") {
                continue;
            }
        }
        let uninstall = key.string("UninstallString");
        let mut location = key.string("InstallLocation").map(|s| PathBuf::from(s.trim_matches('"'))).filter(|p| usable_folder(p));
        for candidate in [key.string("DisplayIcon"), uninstall.clone()].into_iter().flatten() {
            if location.is_some() {
                break;
            }
            location = exe_path(&candidate).and_then(|exe| exe.parent().map(Path::to_path_buf)).filter(|p| usable_folder(p));
        }
        let installed = key
            .string("InstallDate")
            .filter(|d| d.len() == 8 && d.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|d| date_to_unix(d[..4].parse().ok()?, d[4..6].parse().ok()?, d[6..8].parse().ok()?))
            .unwrap_or_else(|| key.written());
        apps.push(App {
            name: display,
            publisher: key.string("Publisher").unwrap_or_default(),
            version: key.string("DisplayVersion").unwrap_or_default(),
            location,
            bytes: key.dword("EstimatedSize").map(|kb| kb as u64 * 1024).unwrap_or(0),
            installed,
            last_used: 0,
            uninstall: uninstall.map(Uninstall::Command).unwrap_or(Uninstall::None),
            ids: vec![format!("reg:{hive}:{flags}:{name}")],
        });
    }
}

fn date_to_unix(year: i64, month: i64, day: i64) -> Option<u64> {
    if !(1990..=2200).contains(&year) || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    // Days from civil date (Howard Hinnant's algorithm).
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    u64::try_from(days * 86_400).ok()
}

pub fn installed_apps() -> Vec<App> {
    let mut apps = Vec::new();
    read_apps(HKEY_LOCAL_MACHINE, KEY_WOW64_64KEY, "HKLM", &mut apps);
    read_apps(HKEY_LOCAL_MACHINE, KEY_WOW64_32KEY, "HKLM", &mut apps);
    read_apps(HKEY_CURRENT_USER, 0, "HKCU", &mut apps);
    // The same product often appears in both registry views.
    let mut seen = std::collections::HashSet::new();
    apps.retain(|a| seen.insert((a.name.to_lowercase(), a.version.clone())));

    let (programs, shortcuts) = launch_history();
    for app in &mut apps {
        let mut last = 0;
        if let Some(location) = &app.location {
            let prefix = format!("{}\\", location.to_string_lossy().trim_end_matches('\\').to_lowercase());
            for (path, time) in &programs {
                if path.starts_with(&prefix) {
                    last = last.max(*time);
                }
            }
        }
        let name = util::squash(&app.name);
        if name.len() >= 4 {
            for (path, time) in &shortcuts {
                let stem = Path::new(path).file_stem().map(|s| util::squash(&s.to_string_lossy())).unwrap_or_default();
                if stem.len() >= 4 && (stem == name || name.starts_with(&stem)) {
                    last = last.max(*time);
                }
            }
        }
        app.last_used = last;
    }
    apps
}

/// Names of software that exists but is not in the Uninstall list: Store and
/// MSIX packages, Start menu shortcuts, and running programs.
pub fn other_app_names() -> Vec<String> {
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
    };
    let mut names = Vec::new();
    if let Some(local) = env("LOCALAPPDATA") {
        if let Ok(entries) = std::fs::read_dir(local.join("Packages")) {
            for entry in entries.flatten() {
                // "AnthropicPBC.Claude_pzs8sxrjxfjjc" -> "AnthropicPBC", "Claude".
                let name = entry.file_name().to_string_lossy().into_owned();
                let family = name.split('_').next().unwrap_or(&name);
                names.extend(family.split('.').map(str::to_string));
            }
        }
    }
    let menus = [
        env("APPDATA").map(|p| p.join("Microsoft\\Windows\\Start Menu\\Programs")),
        env("ProgramData").map(|p| p.join("Microsoft\\Windows\\Start Menu\\Programs")),
    ];
    let mut stack: Vec<(PathBuf, u8)> = menus.into_iter().flatten().map(|p| (p, 0)).collect();
    while let Some((dir, depth)) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() && depth < 2 {
                names.push(entry.file_name().to_string_lossy().into_owned());
                stack.push((path, depth + 1));
            } else if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("lnk")) {
                if let Some(stem) = path.file_stem() {
                    names.push(stem.to_string_lossy().into_owned());
                }
            }
        }
    }
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if !snapshot.is_null() && snapshot as isize != -1 {
            let mut entry: PROCESSENTRY32W = std::mem::zeroed();
            entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
            let mut ok = Process32FirstW(snapshot, &mut entry);
            while ok != 0 {
                let exe = from_wide(&entry.szExeFile);
                names.push(exe.trim_end_matches(".exe").trim_end_matches(".EXE").to_string());
                ok = Process32NextW(snapshot, &mut entry);
            }
            CloseHandle(snapshot);
        }
    }
    names.retain(|n| n.len() >= 3);
    names.sort();
    names.dedup();
    names
}

fn shell_execute(file: &str, params: &str, wait: bool) -> Result<u32, String> {
    let file_w = wide(file);
    let params_w = wide(params);
    let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
    info.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC;
    info.lpFile = file_w.as_ptr();
    info.lpParameters = if params.is_empty() { null() } else { params_w.as_ptr() };
    info.nShow = SW_SHOWNORMAL;
    if unsafe { ShellExecuteExW(&mut info) } == 0 {
        return Err(format!("{} {}", tr!("Could not start", "Không chạy được"), file));
    }
    let mut code = 0u32;
    if !info.hProcess.is_null() {
        if wait {
            unsafe {
                WaitForSingleObject(info.hProcess, INFINITE);
                GetExitCodeProcess(info.hProcess, &mut code);
            }
        }
        unsafe { CloseHandle(info.hProcess) };
    }
    Ok(code)
}

fn still_installed(app: &App) -> bool {
    let Some(id) = app.ids.iter().find_map(|i| i.strip_prefix("reg:")) else { return false };
    let mut parts = id.splitn(3, ':');
    let (Some(hive), Some(flags), Some(name)) = (parts.next(), parts.next(), parts.next()) else { return false };
    let root = if hive == "HKCU" { HKEY_CURRENT_USER } else { HKEY_LOCAL_MACHINE };
    Key::open(root, &format!("{UNINSTALL}\\{name}"), flags.parse().unwrap_or(0)).is_some()
}

pub fn uninstall(app: &App) -> Result<String, String> {
    let Uninstall::Command(command) = &app.uninstall else {
        return Err(tr!("This app has no uninstaller.", "Ứng dụng này không có trình gỡ cài đặt.").into());
    };
    let command = command.trim();
    let (file, params) = if let Some(rest) = command.strip_prefix('"') {
        let end = rest.find('"').unwrap_or(rest.len());
        (rest[..end].to_string(), rest.get(end + 1..).unwrap_or("").trim().to_string())
    } else {
        let lower = command.to_lowercase();
        let end = lower.find(".exe").map(|i| i + 4).unwrap_or_else(|| command.find(' ').unwrap_or(command.len()));
        (command[..end].to_string(), command[end..].trim().to_string())
    };
    // "MsiExec.exe /I{GUID}" opens the repair dialog; /X removes the product.
    let params = if file.to_lowercase().ends_with("msiexec.exe") || file.eq_ignore_ascii_case("msiexec") {
        params.replacen("/I{", "/X{", 1).replacen("/i{", "/X{", 1)
    } else {
        params
    };
    shell_execute(&file, &params, true)?;
    // Many uninstallers relaunch themselves from a temporary copy and exit at once.
    for _ in 0..400 {
        if !still_installed(app) {
            return Ok(format!("{} {}.", tr!("Uninstalled", "Đã gỡ"), app.name));
        }
        std::thread::sleep(Duration::from_millis(1500));
    }
    Ok(format!("{} {}", app.name, tr!("is still installed.", "vẫn còn được cài đặt.")))
}

// ----- shell -------------------------------------------------------------------

pub fn reveal(path: &Path) {
    use std::os::windows::process::CommandExt;
    let _ = std::process::Command::new("explorer.exe")
        .raw_arg(format!("/select,\"{}\"", path.display()))
        .spawn();
}

pub fn open_url(url: &str) {
    unsafe {
        ShellExecuteW(null_mut(), wide("open").as_ptr(), wide(url).as_ptr(), null(), null(), SW_SHOWNORMAL);
    }
}

// ----- HTTP and updates -------------------------------------------------------

struct Handle(*mut c_void);

impl Drop for Handle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { WinHttpCloseHandle(self.0) };
        }
    }
}

fn fetch(url: &str, sink: &mut dyn FnMut(&[u8]) -> Result<(), String>) -> Result<(), String> {
    let rest = url.strip_prefix("https://").ok_or("only https is supported")?;
    let (host, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    let path = if path.is_empty() { "/" } else { path };
    let agent = wide(concat!("RustSweep/", env!("CARGO_PKG_VERSION")));
    let error = |what: &str| format!("{what} ({})", std::io::Error::last_os_error());
    unsafe {
        let session = Handle(WinHttpOpen(agent.as_ptr(), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, null(), null(), 0));
        if session.0.is_null() {
            return Err(error("WinHttpOpen"));
        }
        WinHttpSetTimeouts(session.0, 10_000, 10_000, 15_000, 30_000);
        let connection = Handle(WinHttpConnect(session.0, wide(host).as_ptr(), 443, 0));
        if connection.0.is_null() {
            return Err(error("WinHttpConnect"));
        }
        let request = Handle(WinHttpOpenRequest(connection.0, wide("GET").as_ptr(), wide(path).as_ptr(), null(), null(), null(), WINHTTP_FLAG_SECURE));
        if request.0.is_null() {
            return Err(error("WinHttpOpenRequest"));
        }
        let headers = wide("Accept: application/vnd.github+json, application/octet-stream\r\n");
        WinHttpAddRequestHeaders(request.0, headers.as_ptr(), u32::MAX, WINHTTP_ADDREQ_FLAG_ADD);
        if WinHttpSendRequest(request.0, null(), 0, null(), 0, 0, 0) == 0 || WinHttpReceiveResponse(request.0, null_mut()) == 0 {
            return Err(error(tr!("No connection to GitHub", "Không kết nối được GitHub")));
        }
        let mut status = 0u32;
        let mut size = 4u32;
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            null(),
            (&mut status as *mut u32).cast(),
            &mut size,
            null_mut(),
        );
        if status != 200 {
            return Err(format!("HTTP {status}"));
        }
        let mut buffer = vec![0u8; 64 * 1024];
        loop {
            let mut read = 0u32;
            if WinHttpReadData(request.0, buffer.as_mut_ptr().cast(), buffer.len() as u32, &mut read) == 0 {
                return Err(error("WinHttpReadData"));
            }
            if read == 0 {
                return Ok(());
            }
            sink(&buffer[..read as usize])?;
        }
    }
}

pub fn http_get(url: &str, max: usize) -> Result<Vec<u8>, String> {
    let mut body = Vec::new();
    fetch(url, &mut |chunk| {
        body.extend_from_slice(chunk);
        if body.len() > max { Err("response too large".into()) } else { Ok(()) }
    })?;
    Ok(body)
}

pub fn is_installed() -> bool {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("unins000.exe").is_file()))
        .unwrap_or(false)
}

fn update_dir() -> PathBuf {
    std::env::temp_dir().join("RustSweep-update")
}

pub fn install_update(update: &crate::updates::Update) -> Result<(), String> {
    use sha2::{Digest, Sha256};
    use std::io::Write;

    let url = update.download.as_deref().ok_or("no download for this platform")?;
    let expected = update.sha256.as_deref().ok_or("GitHub published no checksum")?;
    let dir = update_dir();
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let file_path = dir.join(crate::updates::asset_name());
    let mut file = std::fs::File::create(&file_path).map_err(|e| e.to_string())?;
    let mut hasher = Sha256::new();
    let mut written = 0u64;
    fetch(url, &mut |chunk| {
        hasher.update(chunk);
        written += chunk.len() as u64;
        if written > 512 * 1024 * 1024 {
            return Err("download too large".into());
        }
        file.write_all(chunk).map_err(|e| e.to_string())
    })?;
    file.sync_all().map_err(|e| e.to_string())?;
    drop(file);
    let actual: String = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if actual != expected {
        let _ = std::fs::remove_file(&file_path);
        return Err(tr!("The download does not match GitHub's checksum.", "Tệp tải về không khớp mã băm của GitHub.").into());
    }

    if is_installed() {
        shell_execute(
            &file_path.to_string_lossy(),
            "/SILENT /SUPPRESSMSGBOXES /NORESTART /CLOSEAPPLICATIONS",
            false,
        )?;
        return Ok(());
    }
    // Portable: a running executable can be renamed, so swap the files and relaunch.
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let old = exe.with_extension("old");
    let _ = std::fs::remove_file(&old);
    std::fs::rename(&exe, &old).map_err(|e| e.to_string())?;
    if let Err(error) = std::fs::copy(&file_path, &exe) {
        let _ = std::fs::rename(&old, &exe);
        return Err(error.to_string());
    }
    std::process::Command::new(&exe).spawn().map_err(|e| e.to_string())?;
    Ok(())
}

pub fn cleanup_after_update() {
    if let Ok(exe) = std::env::current_exe() {
        let _ = std::fs::remove_file(exe.with_extension("old"));
    }
    let _ = std::fs::remove_dir_all(update_dir());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_registry_paths() {
        assert_eq!(exe_path("\"C:\\Program Files\\App\\app.exe\",0"), Some(PathBuf::from("C:\\Program Files\\App\\app.exe")));
        assert_eq!(exe_path("C:\\Apps\\Tool\\unins000.exe /SILENT"), Some(PathBuf::from("C:\\Apps\\Tool\\unins000.exe")));
        assert_eq!(date_to_unix(2024, 1, 1), Some(1_704_067_200));
        assert_eq!(filetime(116_444_736_000_000_000), 0);
    }

    #[test]
    fn reads_installed_apps() {
        let apps = installed_apps();
        assert!(apps.iter().all(|a| !a.name.is_empty()));
    }
}
