#![cfg_attr(not(test), windows_subsystem = "windows")]

mod shield;

use std::{
    cell::RefCell,
    collections::{HashMap, VecDeque},
    fs,
    path::{Path, PathBuf},
    process::Command,
    rc::Rc,
    time::{Duration, Instant},
};
#[cfg(target_os = "windows")]
use tao::platform::windows::WindowExtWindows;
use tao::{
    dpi::{LogicalPosition, LogicalSize},
    event::{ElementState, Event, StartCause, WindowEvent},
    event_loop::{ControlFlow, EventLoopBuilder},
    keyboard::KeyCode,
    window::{Fullscreen, Icon, Window, WindowBuilder},
};
use url::{form_urlencoded, Url};
use webview2_com::{
    AcceleratorKeyPressedEventHandler, BytesReceivedChangedEventHandler,
    ClearBrowsingDataCompletedHandler, DownloadStartingEventHandler, FaviconChangedEventHandler,
    FindActiveMatchIndexChangedEventHandler, FindMatchCountChangedEventHandler,
    FindStartCompletedHandler, HistoryChangedEventHandler, Microsoft::Web::WebView2::Win32::*,
    SetPermissionStateCompletedHandler, SourceChangedEventHandler, StateChangedEventHandler,
};
use windows_core::{Interface, BOOL, PCWSTR, PWSTR};
use wry::{
    PageLoadEvent, Rect, WebContext, WebView, WebViewBuilder, WebViewBuilderExtWindows,
    WebViewExtWindows,
};

#[cfg(target_os = "windows")]
#[link(name = "user32")]
extern "system" {
    fn MessageBoxW(owner: isize, text: *const u16, caption: *const u16, kind: u32) -> i32;
}

const BAR: f64 = 78.0;
const EXPANDED_BAR: f64 = 300.0;
const NEW_TAB_URL: &str = "fortune://newtab";
const MAX_WALLPAPER_DATA_URL: usize = 6 * 1024 * 1024;
const PROTON_POPUP_URL: &str = "chrome-extension://jplgfhpmjnbigmhklmmbgecoobifkmpa/popup.html";

#[cfg(target_os = "windows")]
#[repr(C)]
struct OpenFileNameW {
    struct_size: u32,
    owner: isize,
    instance: isize,
    filter: *const u16,
    custom_filter: *mut u16,
    max_custom_filter: u32,
    filter_index: u32,
    file: *mut u16,
    max_file: u32,
    file_title: *mut u16,
    max_file_title: u32,
    initial_dir: *const u16,
    title: *const u16,
    flags: u32,
    file_offset: u16,
    file_extension: u16,
    default_extension: *const u16,
    custom_data: isize,
    hook: *mut std::ffi::c_void,
    template_name: *const u16,
    reserved: *mut std::ffi::c_void,
    reserved_dword: u32,
    flags_ex: u32,
}

#[cfg(target_os = "windows")]
#[link(name = "comdlg32")]
extern "system" {
    fn GetSaveFileNameW(file_name: *mut OpenFileNameW) -> i32;
}

#[cfg(target_os = "windows")]
fn choose_download_path(owner: isize, suggested: &Path) -> Option<PathBuf> {
    use std::os::windows::ffi::{OsStrExt, OsStringExt};

    let filter: Vec<u16> = "Todos los archivos\0*.*\0\0".encode_utf16().collect();
    let title: Vec<u16> = "Guardar descarga — Fortune Browser"
        .encode_utf16()
        .chain([0])
        .collect();
    let mut file_buffer = vec![0u16; 32_768];
    if let Some(name) = suggested.file_name() {
        let suggested_name: Vec<u16> = name.encode_wide().collect();
        let copy_len = suggested_name
            .len()
            .min(file_buffer.len().saturating_sub(1));
        file_buffer[..copy_len].copy_from_slice(&suggested_name[..copy_len]);
    }
    let initial_dir = suggested.parent().filter(|path| path.is_dir()).map(|path| {
        path.as_os_str()
            .encode_wide()
            .chain([0])
            .collect::<Vec<_>>()
    });
    let extension = suggested
        .extension()
        .map(|value| value.encode_wide().chain([0]).collect::<Vec<_>>());
    let initial_dir_ptr = initial_dir
        .as_ref()
        .map_or(std::ptr::null(), |value| value.as_ptr());
    let extension_ptr = extension
        .as_ref()
        .map_or(std::ptr::null(), |value| value.as_ptr());

    let mut dialog = OpenFileNameW {
        struct_size: std::mem::size_of::<OpenFileNameW>() as u32,
        owner,
        instance: 0,
        filter: filter.as_ptr(),
        custom_filter: std::ptr::null_mut(),
        max_custom_filter: 0,
        filter_index: 1,
        file: file_buffer.as_mut_ptr(),
        max_file: file_buffer.len() as u32,
        file_title: std::ptr::null_mut(),
        max_file_title: 0,
        initial_dir: initial_dir_ptr,
        title: title.as_ptr(),
        // Explorer-style dialog, existing folders only, and an overwrite prompt.
        flags: 0x0000_0002 | 0x0000_0004 | 0x0000_0008 | 0x0000_0800 | 0x0008_0000 | 0x0080_0000,
        file_offset: 0,
        file_extension: 0,
        default_extension: extension_ptr,
        custom_data: 0,
        hook: std::ptr::null_mut(),
        template_name: std::ptr::null(),
        reserved: std::ptr::null_mut(),
        reserved_dword: 0,
        flags_ex: 0,
    };

    let accepted = unsafe { GetSaveFileNameW(&mut dialog) } != 0;
    if !accepted {
        return None;
    }
    let length = file_buffer
        .iter()
        .position(|value| *value == 0)
        .unwrap_or(file_buffer.len());
    if length == 0 {
        return None;
    }
    Some(PathBuf::from(std::ffi::OsString::from_wide(
        &file_buffer[..length],
    )))
}

struct PendingDownloadSave {
    args: ICoreWebView2DownloadStartingEventArgs,
    deferral: ICoreWebView2Deferral,
    suggested_path: PathBuf,
}

fn atomic_write(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let name = path
        .file_name()
        .and_then(|v| v.to_str())
        .unwrap_or("fortune-data");
    let temporary = parent.join(format!(".{name}.{}.{}.tmp", std::process::id(), stamp));
    {
        let mut f = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&temporary)?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::ffi::OsStrExt;
        #[link(name = "kernel32")]
        extern "system" {
            fn MoveFileExW(a: *const u16, b: *const u16, flags: u32) -> i32;
        }
        let a: Vec<u16> = temporary.as_os_str().encode_wide().chain([0]).collect();
        let b: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        if unsafe { MoveFileExW(a.as_ptr(), b.as_ptr(), 0x1 | 0x8) } == 0 {
            let e = std::io::Error::last_os_error();
            let _ = fs::remove_file(&temporary);
            return Err(e);
        }
        Ok(())
    }
    #[cfg(not(target_os = "windows"))]
    {
        match fs::rename(&temporary, path) {
            Ok(()) => Ok(()),
            Err(e) => {
                let _ = fs::remove_file(&temporary);
                Err(e)
            }
        }
    }
}
fn windows_downloads_directory(fallback: &Path) -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        use std::{ffi::c_void, os::windows::ffi::OsStringExt};
        #[repr(C)]
        struct Guid {
            data1: u32,
            data2: u16,
            data3: u16,
            data4: [u8; 8],
        }
        #[link(name = "shell32")]
        extern "system" {
            fn SHGetKnownFolderPath(
                id: *const Guid,
                flags: u32,
                token: isize,
                path: *mut *mut u16,
            ) -> i32;
        }
        #[link(name = "ole32")]
        extern "system" {
            fn CoTaskMemFree(p: *const c_void);
        }
        const DOWNLOADS: Guid = Guid {
            data1: 0x374DE290,
            data2: 0x123F,
            data3: 0x4565,
            data4: [0x91, 0x64, 0x39, 0xC4, 0x92, 0x5E, 0x46, 0x7B],
        };
        let mut raw: *mut u16 = std::ptr::null_mut();
        let hr = unsafe { SHGetKnownFolderPath(&DOWNLOADS, 0, 0, &mut raw) };
        if hr >= 0 && !raw.is_null() {
            let mut n = 0;
            unsafe {
                while *raw.add(n) != 0 {
                    n += 1;
                }
            }
            let os = std::ffi::OsString::from_wide(unsafe { std::slice::from_raw_parts(raw, n) });
            unsafe {
                CoTaskMemFree(raw.cast());
            }
            let p = PathBuf::from(os);
            if p.is_absolute() {
                return p;
            }
        } else if !raw.is_null() {
            unsafe {
                CoTaskMemFree(raw.cast());
            }
        }
    }
    #[cfg(not(target_os = "windows"))]
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        return home.join("Downloads");
    }
    fallback.join("Downloads")
}

fn load_window_state(data_dir: &Path) -> Option<(f64, f64, f64, f64, bool)> {
    let raw = fs::read_to_string(data_dir.join("window-state.json")).ok()?;
    let value = serde_json::from_str::<serde_json::Value>(&raw).ok()?;
    let x = value.get("x")?.as_f64()?;
    let y = value.get("y")?.as_f64()?;
    let width = value.get("width")?.as_f64()?.clamp(720.0, 3840.0);
    let height = value.get("height")?.as_f64()?.clamp(480.0, 2160.0);
    let maximized = value
        .get("maximized")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    Some((x, y, width, height, maximized))
}

fn save_window_state(window: &tao::window::Window, data_dir: &Path) {
    let scale = window.scale_factor();
    let Some(position) = window.outer_position().ok() else {
        return;
    };
    let position: LogicalPosition<f64> = position.to_logical(scale);
    let size: LogicalSize<f64> = window.inner_size().to_logical(scale);
    let value = serde_json::json!({
        "x":position.x,"y":position.y,
        "width":size.width.max(720.0),"height":size.height.max(480.0),
        "maximized":window.is_maximized()
    });
    if let Ok(bytes) = serde_json::to_vec_pretty(&value) {
        let _ = atomic_write(&data_dir.join("window-state.json"), &bytes);
    }
}

fn load_session(dir: &Path) -> (Vec<(String, String, bool, bool)>, usize) {
    let Ok(raw) = fs::read_to_string(dir.join("session.json")) else {
        return (Vec::new(), 0);
    };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return (Vec::new(), 0);
    };
    let tabs = v
        .get("tabs")
        .and_then(|v| v.as_array())
        .into_iter()
        .flatten()
        .filter_map(|item| {
            let url = item.get("url")?.as_str()?.to_string();
            if url != NEW_TAB_URL && !(url.starts_with("http://") || url.starts_with("https://")) {
                return None;
            }
            let title = item
                .get("title")
                .and_then(|v| v.as_str())
                .unwrap_or("Nueva pestaña")
                .chars()
                .take(240)
                .collect();
            let pinned = item
                .get("pinned")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let muted = item.get("muted").and_then(|v| v.as_bool()).unwrap_or(false);
            Some((url, title, pinned, muted))
        })
        .take(64)
        .collect::<Vec<_>>();
    if tabs.is_empty() {
        return (Vec::new(), 0);
    }
    let current =
        (v.get("current").and_then(|v| v.as_u64()).unwrap_or(0) as usize).min(tabs.len() - 1);
    (tabs, current)
}
fn save_session(dir: &Path, tabs: &[Tab], current: usize) {
    let value = serde_json::json!({"version":1,"current":current.min(tabs.len().saturating_sub(1)),"tabs":tabs.iter().map(|t|serde_json::json!({"url":t.url,"title":t.title,"pinned":t.pinned,"muted":t.muted})).collect::<Vec<_>>()});
    if let Ok(bytes) = serde_json::to_vec_pretty(&value) {
        let _ = atomic_write(&dir.join("session.json"), &bytes);
    }
}
fn browser_shortcut_command(key: u32, control: bool, shift: bool) -> Option<String> {
    if key == 0x75 && !control {
        return Some("focus-address".into());
    }
    if !control {
        return None;
    }
    match key {
        0x09 => Some(if shift { "tab-prev" } else { "tab-next" }.into()),
        0x54 if shift => Some("reopen".into()),
        0x54 => Some("new".into()),
        0x57 => Some("close".into()),
        0x4C => Some("focus-address".into()),
        0x44 => Some("bookmark-add".into()),
        0x4A => Some("panel downloads".into()),
        0x52 => Some("reload".into()),
        0x31..=0x39 => Some(format!("tab-index {}", key - 0x30)),
        _ => None,
    }
}

#[derive(Clone)]
struct Preferences {
    search: String,
    theme: String,
    /// Color propio "#rrggbb"; vacío = el del tema.
    accent: String,
    wallpaper_data_url: Option<String>,
    profile_name: String,
    profile_prompt_dismissed: bool,
    restore_session: bool,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            // Google se ofrece como valor inicial, pero el usuario puede elegir
            // libremente entre varios buscadores desde Ajustes.
            search: "google".into(),
            theme: "wine".into(),
            accent: String::new(),
            wallpaper_data_url: None,
            profile_name: String::new(),
            profile_prompt_dismissed: false,
            restore_session: true,
        }
    }
}

impl Preferences {
    fn load(data_dir: &Path) -> Self {
        let path = data_dir.join("settings.json");
        let mut prefs = Self::default();
        if let Ok(raw) = fs::read_to_string(path) {
            if let Ok(value) = serde_json::from_str::<serde_json::Value>(&raw) {
                if let Some(search) = value.get("search").and_then(|v| v.as_str()) {
                    if [
                        "google",
                        "bing",
                        "duckduckgo",
                        "startpage",
                        "ecosia",
                        "brave",
                    ]
                    .contains(&search)
                    {
                        prefs.search = search.to_string();
                    }
                }
                if let Some(theme) = value.get("theme").and_then(|v| v.as_str()) {
                    if THEMES.contains(&theme) {
                        prefs.theme = theme.to_string();
                    }
                }
                if let Some(accent) = value.get("accent").and_then(|v| v.as_str()) {
                    if is_color(accent) {
                        prefs.accent = accent.to_string();
                    }
                }
                if let Some(name) = value.get("profile_name").and_then(|v| v.as_str()) {
                    prefs.profile_name =
                        name.chars().take(40).collect::<String>().trim().to_string();
                }
                prefs.profile_prompt_dismissed = value
                    .get("profile_prompt_dismissed")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                prefs.restore_session = value
                    .get("restore_session")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true);
            }
        }
        let wallpaper_path = data_dir.join("wallpaper.data-url");
        if let Ok(wallpaper) = fs::read_to_string(wallpaper_path) {
            if wallpaper.len() <= MAX_WALLPAPER_DATA_URL && is_allowed_wallpaper(&wallpaper) {
                prefs.wallpaper_data_url = Some(wallpaper);
            }
        }
        prefs
    }

    fn save(&self, data_dir: &Path) {
        let value = serde_json::json!({
            "search": self.search,
            "theme": self.theme,
            "accent": self.accent,
            "profile_name": self.profile_name,
            "profile_prompt_dismissed": self.profile_prompt_dismissed,
            "restore_session": self.restore_session,
        });
        if let Ok(bytes) = serde_json::to_vec_pretty(&value) {
            let _ = atomic_write(&data_dir.join("settings.json"), &bytes);
        }
        let wallpaper_path = data_dir.join("wallpaper.data-url");
        if let Some(wallpaper) = &self.wallpaper_data_url {
            let _ = atomic_write(&wallpaper_path, wallpaper.as_bytes());
        } else {
            let _ = fs::remove_file(wallpaper_path);
        }
    }
}

#[derive(Clone)]
struct LocalProfile {
    id: String,
    name: String,
    has_avatar: bool,
}

#[derive(Clone, Default)]
struct ProfileStore {
    profiles: Vec<LocalProfile>,
    active_id: Option<String>,
    next_id: u32,
}

impl ProfileStore {
    fn valid_id(id: &str) -> bool {
        id.strip_prefix("profile-")
            .is_some_and(|suffix| !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit()))
    }

    fn avatar_path(data_dir: &Path, id: &str) -> PathBuf {
        data_dir.join("profiles").join(format!("{id}.webp"))
    }

    fn load(data_dir: &Path, prefs: &mut Preferences) -> Self {
        let path = data_dir.join("profiles.json");
        let legacy_avatar = data_dir.join("profile-avatar.webp");
        let profiles_dir = data_dir.join("profiles");
        let _ = fs::create_dir_all(&profiles_dir);
        let mut store = Self {
            next_id: 1,
            ..Self::default()
        };
        let mut should_persist = true;
        let mut needs_legacy_migration = !path.exists();

        match fs::read_to_string(&path) {
            Ok(raw) => match serde_json::from_str::<serde_json::Value>(&raw) {
                Ok(value) if value.get("profiles").and_then(|v| v.as_array()).is_some() => {
                    store.next_id = value
                        .get("next_id")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(1)
                        .clamp(1, u32::MAX as u64) as u32;
                    if let Some(items) = value.get("profiles").and_then(|v| v.as_array()) {
                        for item in items {
                            let id = item.get("id").and_then(|v| v.as_str()).unwrap_or("");
                            let name = item
                                .get("name")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .trim();
                            if !Self::valid_id(id)
                                || name.is_empty()
                                || store.profiles.iter().any(|profile| profile.id == id)
                            {
                                continue;
                            }
                            let avatar = Self::avatar_path(data_dir, id).is_file();
                            store.profiles.push(LocalProfile {
                                id: id.to_string(),
                                name: name.chars().take(40).collect(),
                                has_avatar: avatar,
                            });
                        }
                    }
                    // Repara next_id si un archivo antiguo/editado conserva
                    // un contador inferior al ID más alto existente.
                    let minimum_next = store
                        .profiles
                        .iter()
                        .filter_map(|profile| {
                            profile.id.strip_prefix("profile-")?.parse::<u32>().ok()
                        })
                        .max()
                        .map(|id| id.saturating_add(1))
                        .unwrap_or(1);
                    store.next_id = store.next_id.max(minimum_next).max(1);
                    let active = value
                        .get("active_id")
                        .and_then(|v| v.as_str())
                        .filter(|id| store.profiles.iter().any(|profile| profile.id == *id));
                    store.active_id = active.map(ToOwned::to_owned);
                }
                Ok(_) | Err(_) => {
                    // Conserva una copia recuperable antes de reconstruir desde
                    // los ajustes del perfil único de versiones anteriores.
                    let backup = data_dir.join("profiles.json.corrupt.bak");
                    if !backup.exists() {
                        let _ = fs::copy(&path, &backup);
                    }
                    needs_legacy_migration = true;
                }
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                needs_legacy_migration = true;
            }
            Err(_) => {
                // Si existe pero no puede leerse, no sobrescribir ni limpiar
                // la identidad que el usuario ya tuviera configurada.
                should_persist = false;
            }
        }

        if needs_legacy_migration && (!prefs.profile_name.is_empty() || legacy_avatar.is_file()) {
            let id = "profile-1".to_string();
            let avatar_path = Self::avatar_path(data_dir, &id);
            let has_avatar =
                legacy_avatar.is_file() && fs::copy(&legacy_avatar, &avatar_path).is_ok();
            let name = if prefs.profile_name.is_empty() {
                "Mi perfil".to_string()
            } else {
                prefs.profile_name.clone()
            };
            store.profiles.push(LocalProfile {
                id: id.clone(),
                name,
                has_avatar,
            });
            store.active_id = Some(id);
            store.next_id = 2;
        }

        if should_persist {
            store.apply_active(data_dir, prefs);
            let _ = store.save(data_dir);
        }
        store
    }

    fn save(&self, data_dir: &Path) -> Result<(), String> {
        let value = serde_json::json!({
            "version": 1,
            "next_id": self.next_id,
            "active_id": self.active_id,
            "profiles": self.profiles.iter().map(|profile| serde_json::json!({
                "id": profile.id,
                "name": profile.name,
            })).collect::<Vec<_>>(),
        });
        let bytes = serde_json::to_vec_pretty(&value)
            .map_err(|error| format!("No se pudieron serializar los perfiles: {error}"))?;
        let path = data_dir.join("profiles.json");
        let temporary = data_dir.join("profiles.json.tmp");
        fs::write(&temporary, bytes).map_err(|error| {
            format!("No se pudo escribir el archivo temporal de perfiles: {error}")
        })?;

        if fs::rename(&temporary, &path).is_ok() {
            return Ok(());
        }

        // En Windows, si el runtime no reemplaza el destino con rename,
        // conserva una copia recuperable antes de sustituirlo.
        let backup = data_dir.join("profiles.json.replace.bak");
        let had_original = path.is_file();
        let _ = fs::remove_file(&backup);
        if had_original {
            if let Err(error) = fs::copy(&path, &backup) {
                let _ = fs::remove_file(&temporary);
                return Err(format!("No se pudo respaldar profiles.json: {error}"));
            }
            if let Err(error) = fs::remove_file(&path) {
                let _ = fs::remove_file(&temporary);
                let _ = fs::remove_file(&backup);
                return Err(format!(
                    "No se pudo preparar profiles.json para reemplazo: {error}"
                ));
            }
        }
        match fs::rename(&temporary, &path) {
            Ok(()) => {
                let _ = fs::remove_file(&backup);
                Ok(())
            }
            Err(error) => {
                if had_original {
                    let _ = fs::copy(&backup, &path);
                }
                let _ = fs::remove_file(&temporary);
                Err(format!("No se pudo guardar profiles.json: {error}"))
            }
        }
    }

    fn apply_active(&self, data_dir: &Path, prefs: &mut Preferences) {
        let alias = data_dir.join("profile-avatar.webp");
        if let Some(active) = self
            .active_id
            .as_deref()
            .and_then(|id| self.profiles.iter().find(|p| p.id == id))
        {
            prefs.profile_name = active.name.clone();
            prefs.profile_prompt_dismissed = true;
            let source = Self::avatar_path(data_dir, &active.id);
            if active.has_avatar && source.is_file() {
                // Se copia al cambiar/editar el perfil (no durante cada render).
                // No comparar solo tamaños: dos fotografías distintas pueden
                // tener exactamente la misma longitud.
                let _ = fs::copy(source, &alias);
            } else {
                let _ = fs::remove_file(&alias);
            }
        } else {
            prefs.profile_name.clear();
            let _ = fs::remove_file(&alias);
        }
        prefs.save(data_dir);
    }

    fn list_json(&self) -> serde_json::Value {
        serde_json::json!({
            "active": self.active_id,
            "items": self.profiles.iter().map(|profile| serde_json::json!({
                "id": profile.id,
                "name": profile.name,
                "avatar": profile.has_avatar,
                "active": self.active_id.as_deref() == Some(profile.id.as_str()),
            })).collect::<Vec<_>>(),
        })
    }

    fn create(
        &mut self,
        data_dir: &Path,
        name: String,
        avatar: Option<&[u8]>,
        prefs: &mut Preferences,
    ) -> Result<(), String> {
        let name = name
            .trim()
            .chars()
            .filter(|ch| !ch.is_control())
            .take(40)
            .collect::<String>();
        if name.is_empty() {
            return Err("Escribe un nombre para el perfil.".into());
        }
        let mut next = self.next_id.max(1);
        while self
            .profiles
            .iter()
            .any(|profile| profile.id == format!("profile-{next}"))
        {
            next = next
                .checked_add(1)
                .ok_or("Se alcanzó el máximo de perfiles locales.")?;
        }
        let id = format!("profile-{next}");
        let next_id = next
            .checked_add(1)
            .ok_or("Se alcanzó el máximo de perfiles locales.")?;
        if let Some(bytes) = avatar {
            let folder = data_dir.join("profiles");
            fs::create_dir_all(&folder)
                .map_err(|e| format!("No se pudo crear la carpeta de perfiles: {e}"))?;
            fs::write(Self::avatar_path(data_dir, &id), bytes)
                .map_err(|e| format!("No se pudo guardar la fotografía: {e}"))?;
        }
        let previous_active = self.active_id.clone();
        let previous_next = self.next_id;
        self.profiles.push(LocalProfile {
            id: id.clone(),
            name,
            has_avatar: avatar.is_some(),
        });
        self.active_id = Some(id.clone());
        self.next_id = next_id;
        if let Err(error) = self.save(data_dir) {
            self.profiles.retain(|profile| profile.id != id);
            self.active_id = previous_active;
            self.next_id = previous_next;
            if avatar.is_some() {
                let _ = fs::remove_file(Self::avatar_path(data_dir, &id));
            }
            return Err(error);
        }
        self.apply_active(data_dir, prefs);
        Ok(())
    }

    fn update_active(
        &mut self,
        data_dir: &Path,
        name: String,
        avatar: Option<&[u8]>,
        remove_avatar: bool,
        prefs: &mut Preferences,
    ) -> Result<(), String> {
        let id = self
            .active_id
            .clone()
            .ok_or("No hay un perfil activo para editar.")?;
        let index = self
            .profiles
            .iter()
            .position(|profile| profile.id == id)
            .ok_or("El perfil activo ya no existe.")?;
        let name = name
            .trim()
            .chars()
            .filter(|ch| !ch.is_control())
            .take(40)
            .collect::<String>();
        if name.is_empty() {
            return Err("Escribe un nombre para el perfil.".into());
        }
        let avatar_path = Self::avatar_path(data_dir, &id);
        let previous_avatar =
            if avatar_path.exists() {
                Some(fs::read(&avatar_path).map_err(|error| {
                    format!("No se pudo respaldar la fotografía actual: {error}")
                })?)
            } else {
                None
            };

        if let Some(bytes) = avatar {
            let temporary = avatar_path.with_extension("webp.tmp");
            fs::write(&temporary, bytes)
                .map_err(|e| format!("No se pudo guardar la fotografía temporal: {e}"))?;
            if let Err(error) = fs::copy(&temporary, &avatar_path) {
                let _ = fs::remove_file(&temporary);
                return Err(format!("No se pudo actualizar la fotografía: {error}"));
            }
            let _ = fs::remove_file(&temporary);
        } else if remove_avatar && avatar_path.exists() {
            fs::remove_file(&avatar_path)
                .map_err(|e| format!("No se pudo quitar la fotografía: {e}"))?;
        }

        let previous_profile = self.profiles[index].clone();
        self.profiles[index].name = name;
        self.profiles[index].has_avatar = avatar_path.is_file();
        if let Err(error) = self.save(data_dir) {
            self.profiles[index] = previous_profile;
            match previous_avatar {
                Some(bytes) => {
                    let _ = fs::write(&avatar_path, bytes);
                }
                None => {
                    let _ = fs::remove_file(&avatar_path);
                }
            }
            return Err(error);
        }
        self.apply_active(data_dir, prefs);
        Ok(())
    }

    fn switch(&mut self, data_dir: &Path, id: &str, prefs: &mut Preferences) -> Result<(), String> {
        if !self.profiles.iter().any(|profile| profile.id == id) {
            return Err("No se encontró ese perfil local.".into());
        }
        let previous = self.active_id.clone();
        self.active_id = Some(id.to_string());
        if let Err(error) = self.save(data_dir) {
            self.active_id = previous;
            return Err(error);
        }
        self.apply_active(data_dir, prefs);
        Ok(())
    }

    fn logout(&mut self, data_dir: &Path, prefs: &mut Preferences) -> Result<(), String> {
        let previous = self.active_id.clone();
        self.active_id = None;
        if let Err(error) = self.save(data_dir) {
            self.active_id = previous;
            return Err(error);
        }
        prefs.profile_name.clear();
        prefs.profile_prompt_dismissed = false;
        let _ = fs::remove_file(data_dir.join("profile-avatar.webp"));
        prefs.save(data_dir);
        Ok(())
    }
}

// Los nombres coinciden con las paletas de theme.js (una prueba lo comprueba).
#[rustfmt::skip]
const THEMES: [&str; 14] = ["wine", "midnight", "ocean", "light", "midnight-wine", "obsidian", "crimson", "gold", "emerald", "arctic", "amethyst", "graphite", "rosewood", "deep-ocean"];

fn is_color(value: &str) -> bool {
    value.len() == 7 && value.starts_with('#') && value[1..].bytes().all(|b| b.is_ascii_hexdigit())
}

fn safe_favicon_uri(value: &str) -> Option<String> {
    let parsed = Url::parse(value.trim()).ok()?;
    if !matches!(parsed.scheme(), "http" | "https")
        || parsed.host_str().is_none()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return None;
    }
    Some(parsed.to_string())
}

fn is_allowed_wallpaper(value: &str) -> bool {
    value.starts_with("data:image/png;base64,")
        || value.starts_with("data:image/jpeg;base64,")
        || value.starts_with("data:image/webp;base64,")
}

fn decode_base64(input: &str) -> Option<Vec<u8>> {
    let mut output = Vec::with_capacity(input.len() * 3 / 4);
    let mut accumulator: u32 = 0;
    let mut bits: u32 = 0;
    for byte in input.bytes() {
        let value = match byte {
            b'A'..=b'Z' => (byte - b'A') as u32,
            b'a'..=b'z' => (byte - b'a' + 26) as u32,
            b'0'..=b'9' => (byte - b'0' + 52) as u32,
            b'+' => 62,
            b'/' => 63,
            b'=' => break,
            b'\r' | b'\n' | b' ' | b'\t' => continue,
            _ => return None,
        };
        accumulator = (accumulator << 6) | value;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            output.push(((accumulator >> bits) & 0xff) as u8);
            accumulator &= (1u32 << bits).saturating_sub(1);
        }
    }
    Some(output)
}

fn build_new_tab_html(preferences: &Preferences) -> String {
    let configuration = serde_json::json!({
        "search": preferences.search,
        "wallpaper": preferences.wallpaper_data_url,
        "theme": preferences.theme,
        "accent": preferences.accent,
        "profileName": preferences.profile_name,
    });
    include_str!("newtab.html")
        .replace("/*__THEME_JS__*/", include_str!("theme.js"))
        .replace("__FORTUNE_CONFIG__", &configuration.to_string())
}

fn default_window_icon() -> Option<Icon> {
    Icon::from_rgba(include_bytes!("icon.rgba").to_vec(), 64, 64).ok()
}

fn load_window_icon(data_dir: &Path) -> Option<Icon> {
    let custom_path = data_dir.join("custom-icon.rgba");
    if let Ok(bytes) = fs::read(custom_path) {
        if bytes.len() == 64 * 64 * 4 {
            if let Ok(icon) = Icon::from_rgba(bytes, 64, 64) {
                return Some(icon);
            }
        }
    }
    default_window_icon()
}

struct Tab {
    id: u32,
    url: String,
    title: String,
    favicon_uri: Option<String>,
    pinned: bool,
    audio_playing: bool,
    muted: bool,
    view: Option<WebView>,
    used: u64,
}

fn reorder_tabs(
    tabs: &mut Vec<Tab>,
    current: &mut usize,
    from_id: u32,
    target_id: u32,
    after: bool,
) -> bool {
    if from_id == target_id {
        return false;
    }
    let Some(from_index) = tabs.iter().position(|tab| tab.id == from_id) else {
        return false;
    };
    let Some(target_index_before) = tabs.iter().position(|tab| tab.id == target_id) else {
        return false;
    };
    if tabs[from_index].pinned != tabs[target_index_before].pinned {
        return false;
    }
    let Some(active_id) = tabs.get(*current).map(|tab| tab.id) else {
        return false;
    };
    let moving = tabs.remove(from_index);
    let Some(target_index) = tabs.iter().position(|tab| tab.id == target_id) else {
        tabs.insert(from_index.min(tabs.len()), moving);
        return false;
    };
    let insert_at = (target_index + if after { 1 } else { 0 }).min(tabs.len());
    tabs.insert(insert_at, moving);
    *current = tabs.iter().position(|tab| tab.id == active_id).unwrap_or(0);
    true
}

// Los módulos de integración WhatsApp y multimedia están protegidos de cambios
// automáticos: se validan y compilan, pero se conserva intacto su formato fuente.
#[rustfmt::skip]
#[allow(clippy::chunks_exact_to_as_chunks)]
mod media;
mod proxy;
#[rustfmt::skip]
mod wa;
mod rules;
mod win;

enum Msg {
    F11,
    Escape(u32),
    ExitFullscreen,
    Native,
    PopupChanged(u32),
    PopupClose(u32),
    DialogDone(bool, String),
    Wa(String),
    ProtonDismiss,
    DownloadsPopupDismiss,
    DownloadsPopupReady,
    Ui(String),
    Url(u32, String),
    SourceUrl(u32, String),
    Title(u32, String),
    Loaded(u32, String),
    Open(String),
    Count,
    DownloadsChanged,
    DownloadStateChanged(u64, String, Option<PathBuf>, u64, u64, bool),
    DownloadProgress(u64, u64, u64),
    DownloadToast(String, bool),
    DownloadStarted(u32),
    ChooseDownload(u64),
    PermissionResult(String),
    ProcessFailed(u32),
    CosmeticProbe(u32, String),
    FiltersUpdated,
    FindCount(u32, i32, i32),
    AudioState(u32, bool),
    FaviconChanged(u32, Option<String>),
}

fn set_site_permission(
    view: &WebView,
    origin: &str,
    permission: &str,
    decision: &str,
    scope: &str,
    proxy: tao::event_loop::EventLoopProxy<Msg>,
) -> Result<(), String> {
    let (kind, state, label) = match (permission, decision) {
        ("microphone", "allow") => (
            COREWEBVIEW2_PERMISSION_KIND_MICROPHONE,
            COREWEBVIEW2_PERMISSION_STATE_ALLOW,
            "Micrófono",
        ),
        ("microphone", "deny") => (
            COREWEBVIEW2_PERMISSION_KIND_MICROPHONE,
            COREWEBVIEW2_PERMISSION_STATE_DENY,
            "Micrófono",
        ),
        ("microphone", "default") => (
            COREWEBVIEW2_PERMISSION_KIND_MICROPHONE,
            COREWEBVIEW2_PERMISSION_STATE_DEFAULT,
            "Micrófono",
        ),
        ("camera", "allow") => (
            COREWEBVIEW2_PERMISSION_KIND_CAMERA,
            COREWEBVIEW2_PERMISSION_STATE_ALLOW,
            "Cámara",
        ),
        ("camera", "deny") => (
            COREWEBVIEW2_PERMISSION_KIND_CAMERA,
            COREWEBVIEW2_PERMISSION_STATE_DENY,
            "Cámara",
        ),
        ("camera", "default") => (
            COREWEBVIEW2_PERMISSION_KIND_CAMERA,
            COREWEBVIEW2_PERMISSION_STATE_DEFAULT,
            "Cámara",
        ),
        ("location", "allow") => (
            COREWEBVIEW2_PERMISSION_KIND_GEOLOCATION,
            COREWEBVIEW2_PERMISSION_STATE_ALLOW,
            "Ubicación",
        ),
        ("location", "deny") => (
            COREWEBVIEW2_PERMISSION_KIND_GEOLOCATION,
            COREWEBVIEW2_PERMISSION_STATE_DENY,
            "Ubicación",
        ),
        ("location", "default") => (
            COREWEBVIEW2_PERMISSION_KIND_GEOLOCATION,
            COREWEBVIEW2_PERMISSION_STATE_DEFAULT,
            "Ubicación",
        ),
        ("notifications", "allow") => (
            COREWEBVIEW2_PERMISSION_KIND_NOTIFICATIONS,
            COREWEBVIEW2_PERMISSION_STATE_ALLOW,
            "Notificaciones",
        ),
        ("notifications", "deny") => (
            COREWEBVIEW2_PERMISSION_KIND_NOTIFICATIONS,
            COREWEBVIEW2_PERMISSION_STATE_DENY,
            "Notificaciones",
        ),
        ("notifications", "default") => (
            COREWEBVIEW2_PERMISSION_KIND_NOTIFICATIONS,
            COREWEBVIEW2_PERMISSION_STATE_DEFAULT,
            "Notificaciones",
        ),
        _ => return Err("Tipo de permiso o decisión no reconocidos".into()),
    };
    // SetPermissionState recibe un LPCWSTR/PCWSTR UTF-16 terminado en NUL.
    // El buffer permanece vivo durante la llamada COM.
    let origin_wide: Vec<u16> = origin.encode_utf16().chain(std::iter::once(0)).collect();
    let origin_ptr = PCWSTR(origin_wide.as_ptr());
    let label = label.to_string();
    let scope = scope.to_string();
    let completed = SetPermissionStateCompletedHandler::create(Box::new(move |hr| {
        let payload =
            serde_json::json!({"kind": label, "scope": scope, "ok": hr.is_ok()}).to_string();
        let _ = proxy.send_event(Msg::PermissionResult(payload));
        Ok(())
    }));
    let core = view.webview();
    unsafe {
        let versioned = core
            .cast::<ICoreWebView2_13>()
            .map_err(|e| format!("WebView2 no admite administrar permisos: {e}"))?;
        let profile = versioned
            .Profile()
            .map_err(|e| format!("No se pudo acceder al perfil de WebView2: {e}"))?;
        let profile = profile
            .cast::<ICoreWebView2Profile4>()
            .map_err(|e| format!("El runtime de WebView2 no admite permisos por sitio: {e}"))?;
        profile
            .SetPermissionState(kind, origin_ptr, state, &completed)
            .map_err(|e| format!("No se pudo actualizar el permiso: {e}"))?;
    }
    Ok(())
}

#[derive(Clone)]
struct PageRecord {
    title: String,
    url: String,
    visits: u32,
    last_visited: u64,
}

#[derive(Clone)]
struct HistorySuggestion {
    value: String,
    label: String,
    url: String,
    kind: &'static str,
    search: bool,
    visits: u32,
    recency: usize,
    source_priority: u8,
}

const MAX_HISTORY_SUGGESTIONS: usize = 250;

fn extract_search_term(url: &str) -> Option<String> {
    let parsed = Url::parse(url).ok()?;
    let host = parsed.host_str()?.to_ascii_lowercase();
    let is_search_host = host.split('.').any(|label| {
        matches!(
            label,
            "google" | "bing" | "duckduckgo" | "brave" | "ecosia" | "startpage"
        )
    });
    if !is_search_host {
        return None;
    }

    parsed
        .query_pairs()
        .find(|(key, _)| key.eq_ignore_ascii_case("q") || key.eq_ignore_ascii_case("query"))
        .map(|(_, value)| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn build_history_suggestions(
    history: &VecDeque<PageRecord>,
    bookmarks: &VecDeque<PageRecord>,
    query: &str,
) -> Vec<serde_json::Value> {
    let query = query.trim().to_lowercase();
    let mut positions: HashMap<String, usize> =
        HashMap::with_capacity(history.len() + bookmarks.len());
    let mut items: Vec<HistorySuggestion> = Vec::with_capacity(history.len() + bookmarks.len());

    // Los marcadores se insertan primero para que, si una URL también aparece
    // en el historial, conserve la etiqueta de marcador y no se duplique.
    for (recency, record) in bookmarks.iter().enumerate() {
        let key = format!("url:{}", record.url.to_lowercase());
        if let std::collections::hash_map::Entry::Vacant(entry) = positions.entry(key) {
            entry.insert(items.len());
            items.push(HistorySuggestion {
                value: record.url.clone(),
                label: if record.title.trim().is_empty() {
                    record.url.clone()
                } else {
                    record.title.clone()
                },
                url: record.url.clone(),
                kind: "Marcador",
                search: false,
                visits: record.visits.max(1),
                recency,
                source_priority: 0,
            });
        }
    }

    // El historial ya se conserva de más reciente a más antiguo. Se mantiene
    // esa posición como desempate estable después de sumar visitas duplicadas.
    for (recency, record) in history.iter().enumerate() {
        let (value, label, kind, search) = match extract_search_term(&record.url) {
            Some(term) => (
                term.clone(),
                format!("Buscar: {term}"),
                "Búsqueda anterior",
                true,
            ),
            None => (
                record.url.clone(),
                if record.title.trim().is_empty() {
                    record.url.clone()
                } else {
                    record.title.clone()
                },
                "Página visitada",
                false,
            ),
        };
        let key = format!(
            "{}:{}",
            if search { "search" } else { "url" },
            value.to_lowercase()
        );
        match positions.entry(key) {
            std::collections::hash_map::Entry::Occupied(entry) => {
                let item_index = *entry.get();
                items[item_index].visits = items[item_index]
                    .visits
                    .saturating_add(record.visits.max(1));
            }
            std::collections::hash_map::Entry::Vacant(entry) => {
                entry.insert(items.len());
                items.push(HistorySuggestion {
                    value,
                    label,
                    url: record.url.clone(),
                    kind,
                    search,
                    visits: record.visits.max(1),
                    recency,
                    source_priority: 1,
                });
            }
        }
    }

    let mut ranked: Vec<(u8, HistorySuggestion)> = items
        .into_iter()
        .filter_map(|item| {
            let score = if query.is_empty() {
                1
            } else if item.value.to_lowercase().starts_with(&query) {
                4
            } else if item.label.to_lowercase().contains(&query) {
                3
            } else if item.url.to_lowercase().contains(&query) {
                2
            } else {
                0
            };
            (score > 0).then_some((score, item))
        })
        .collect();

    ranked.sort_by(|(score_a, a), (score_b, b)| {
        score_b
            .cmp(score_a)
            .then_with(|| a.source_priority.cmp(&b.source_priority))
            .then_with(|| b.visits.cmp(&a.visits))
            .then_with(|| a.recency.cmp(&b.recency))
    });

    ranked
        .into_iter()
        .take(MAX_HISTORY_SUGGESTIONS)
        .map(|(_, item)| {
            serde_json::json!({
                "value": item.value,
                "label": item.label,
                "url": item.url,
                "kind": item.kind,
                "search": item.search,
                "visits": item.visits,
            })
        })
        .collect()
}

struct BrowserData {
    bookmarks: VecDeque<PageRecord>,
    history: VecDeque<PageRecord>,
    bookmarks_path: PathBuf,
    history_path: PathBuf,
}

impl BrowserData {
    fn load(data_dir: &Path) -> Self {
        fn read_records(path: &Path, limit: usize) -> VecDeque<PageRecord> {
            let parse_records = |candidate: &Path| -> Option<VecDeque<PageRecord>> {
                let raw = fs::read_to_string(candidate).ok()?;
                let value = serde_json::from_str::<serde_json::Value>(&raw).ok()?;
                let records = value.as_array()?;
                Some(
                    records
                        .iter()
                        .filter_map(|item| {
                            Some(PageRecord {
                                title: item.get("title")?.as_str()?.to_string(),
                                url: item.get("url")?.as_str()?.to_string(),
                                visits: item.get("visits").and_then(|v| v.as_u64()).unwrap_or(1)
                                    as u32,
                                last_visited: item
                                    .get("last_visited")
                                    .and_then(|v| v.as_u64())
                                    .unwrap_or(0),
                            })
                        })
                        .filter(|item| {
                            item.url.starts_with("http://") || item.url.starts_with("https://")
                        })
                        .take(limit)
                        .collect(),
                )
            };

            // Recupera respaldos que una versión anterior pudo dejar al fallar
            // durante el reemplazo. Los guardados nuevos ya no generan .bak.
            parse_records(path)
                .or_else(|| parse_records(&path.with_extension("json.replace.bak")))
                .unwrap_or_default()
        }
        let bookmarks_path = data_dir.join("bookmarks.json");
        let history_path = data_dir.join("history.json");
        Self {
            bookmarks: read_records(&bookmarks_path, 500),
            history: read_records(&history_path, 250),
            bookmarks_path,
            history_path,
        }
    }

    fn save_records(path: &Path, records: &VecDeque<PageRecord>) {
        let value = records
            .iter()
            .map(|record| {
                serde_json::json!({
                    "title": record.title,
                    "url": record.url,
                    "visits": record.visits,
                    "last_visited": record.last_visited,
                })
            })
            .collect::<Vec<_>>();
        let Ok(bytes) = serde_json::to_vec_pretty(&value) else {
            return;
        };
        let _ = atomic_write(path, &bytes);
    }

    fn visit(&mut self, url: &str, title: &str) {
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            return;
        }
        let mut visits = 1;
        if let Some(index) = self.history.iter().position(|entry| entry.url == url) {
            visits += self.history.remove(index).map_or(0, |entry| entry.visits);
        }
        self.history.push_front(PageRecord {
            visits,
            title: if title.trim().is_empty() {
                url.to_string()
            } else {
                title.to_string()
            },
            url: url.to_string(),
            last_visited: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs(),
        });
        self.history.truncate(250);
        Self::save_records(&self.history_path, &self.history);
    }

    fn add_bookmark(&mut self, url: &str, title: &str) {
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            return;
        }
        if let Some(index) = self.bookmarks.iter().position(|entry| entry.url == url) {
            self.bookmarks.remove(index);
        }
        self.bookmarks.push_front(PageRecord {
            visits: 1,
            title: if title.trim().is_empty() {
                url.to_string()
            } else {
                title.to_string()
            },
            url: url.to_string(),
            last_visited: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs(),
        });
        self.bookmarks.truncate(500);
        Self::save_records(&self.bookmarks_path, &self.bookmarks);
    }

    fn remove_bookmark(&mut self, index: usize) {
        if index < self.bookmarks.len() {
            self.bookmarks.remove(index);
            Self::save_records(&self.bookmarks_path, &self.bookmarks);
        }
    }

    fn update_bookmark(&mut self, index: usize, title: &str) {
        let title = title.trim().chars().take(160).collect::<String>();
        if title.is_empty() {
            return;
        }
        if let Some(record) = self.bookmarks.get_mut(index) {
            record.title = title;
            Self::save_records(&self.bookmarks_path, &self.bookmarks);
        }
    }

    fn remove_history(&mut self, index: usize) {
        if index < self.history.len() {
            self.history.remove(index);
            Self::save_records(&self.history_path, &self.history);
        }
    }

    fn import_bookmarks(&mut self, items: &[serde_json::Value]) -> usize {
        let mut imported = 0usize;
        for item in items.iter().take(500) {
            let Some(url) = item.get("url").and_then(|v| v.as_str()) else {
                continue;
            };
            let Ok(parsed) = Url::parse(url) else {
                continue;
            };
            if !matches!(parsed.scheme(), "http" | "https") {
                continue;
            }
            let title = item
                .get("title")
                .and_then(|v| v.as_str())
                .unwrap_or(url)
                .trim()
                .chars()
                .take(160)
                .collect::<String>();
            let title = if title.is_empty() {
                url.to_string()
            } else {
                title
            };
            if let Some(position) = self.bookmarks.iter().position(|record| record.url == url) {
                self.bookmarks.remove(position);
            }
            self.bookmarks.push_front(PageRecord {
                title,
                url: url.to_string(),
                visits: 1,
                last_visited: std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs(),
            });
            imported += 1;
        }
        self.bookmarks.truncate(500);
        if imported > 0 {
            Self::save_records(&self.bookmarks_path, &self.bookmarks);
        }
        imported
    }

    fn clear_history(&mut self) {
        self.history.clear();
        Self::save_records(&self.history_path, &self.history);
    }

    fn update_history_title(&mut self, url: &str, title: &str) {
        if title.trim().is_empty() {
            return;
        }
        if let Some(record) = self.history.iter_mut().find(|record| record.url == url) {
            record.title = title.to_string();
            Self::save_records(&self.history_path, &self.history);
        }
    }

    fn suggestions_json(&self, query: &str) -> Vec<serde_json::Value> {
        build_history_suggestions(&self.history, &self.bookmarks, query)
    }

    fn records_json(records: &VecDeque<PageRecord>) -> Vec<serde_json::Value> {
        records
            .iter()
            .map(|record| {
                serde_json::json!({
                    "title": record.title,
                    "url": record.url,
                    "lastVisited": record.last_visited,
                })
            })
            .collect()
    }
}

#[derive(Clone)]
struct DownloadEntry {
    id: u64,
    tab_id: u32,
    url: String,
    path: String,
    status: String,
    received_bytes: u64,
    total_bytes: u64,
    can_resume: bool,
    operation_attached: bool,
}

struct DownloadStore {
    entries: VecDeque<DownloadEntry>,
    next_id: u64,
    history_path: PathBuf,
    downloads_dir: PathBuf,
    operations: HashMap<u64, ICoreWebView2DownloadOperation>,
}

impl DownloadStore {
    fn load(data_dir: &Path) -> Self {
        let history_path = data_dir.join("downloads.json");
        let downloads_dir = windows_downloads_directory(data_dir);
        let mut entries = VecDeque::new();
        if let Ok(raw) = fs::read_to_string(&history_path) {
            if let Ok(value) = serde_json::from_str::<serde_json::Value>(&raw) {
                if let Some(items) = value.as_array() {
                    for item in items.iter().take(50) {
                        if let (Some(id), Some(url), Some(path), Some(status)) = (
                            item.get("id").and_then(|v| v.as_u64()),
                            item.get("url").and_then(|v| v.as_str()),
                            item.get("path").and_then(|v| v.as_str()),
                            item.get("status").and_then(|v| v.as_str()),
                        ) {
                            entries.push_back(DownloadEntry {
                                id,
                                tab_id: item.get("tab_id").and_then(|v| v.as_u64()).unwrap_or(0)
                                    as u32,
                                url: url.to_string(),
                                path: path.to_string(),
                                status: if status == "En curso" || status == "Pausada" {
                                    "Interrumpida".into()
                                } else {
                                    status.to_string()
                                },
                                received_bytes: item
                                    .get("received_bytes")
                                    .and_then(|v| v.as_u64())
                                    .unwrap_or(0),
                                total_bytes: item
                                    .get("total_bytes")
                                    .and_then(|v| v.as_u64())
                                    .unwrap_or(0),
                                can_resume: false,
                                operation_attached: false,
                            });
                        }
                    }
                }
            }
        }
        let next_id = entries
            .iter()
            .map(|entry| entry.id)
            .max()
            .unwrap_or(0)
            .saturating_add(1);
        Self {
            entries,
            next_id,
            history_path,
            downloads_dir,
            operations: HashMap::new(),
        }
    }

    fn safe_name(name: &str) -> String {
        let cleaned = name
            .chars()
            .map(|ch| {
                if ch.is_control()
                    || matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
                {
                    '_'
                } else {
                    ch
                }
            })
            .collect::<String>();
        let cleaned = cleaned.trim().trim_matches('.').to_string();
        if cleaned.is_empty() || matches!(cleaned.as_str(), "." | "..") {
            "archivo-descargado".into()
        } else {
            cleaned
        }
    }

    fn destination(&self, url: &str, suggested: &Path) -> PathBuf {
        let _ = fs::create_dir_all(&self.downloads_dir);
        let suggested_name = suggested
            .file_name()
            .and_then(|v| v.to_str())
            .filter(|v| !v.trim().is_empty());
        let url_name = Url::parse(url)
            .ok()
            .and_then(|parsed| {
                parsed
                    .path_segments()
                    .and_then(|mut segments| segments.next_back().map(str::to_string))
            })
            .filter(|v| !v.is_empty());
        let name = Self::safe_name(
            suggested_name
                .or(url_name.as_deref())
                .unwrap_or("archivo-descargado"),
        );
        let original = Path::new(&name);
        let stem = original
            .file_stem()
            .and_then(|v| v.to_str())
            .unwrap_or("archivo");
        let extension = original
            .extension()
            .and_then(|v| v.to_str())
            .map(|v| format!(".{v}"))
            .unwrap_or_default();
        let first = self.downloads_dir.join(&name);
        let is_reserved = |candidate: &PathBuf| {
            self.entries.iter().any(|entry| {
                (entry.status == "En curso" || entry.status == "Pausada")
                    && Path::new(&entry.path) == candidate
            })
        };
        if !first.exists() && !is_reserved(&first) {
            return first;
        }
        for suffix in 1..10_000 {
            let candidate = self
                .downloads_dir
                .join(format!("{stem} ({suffix}){extension}"));
            if !candidate.exists() && !is_reserved(&candidate) {
                return candidate;
            }
        }
        self.downloads_dir
            .join(format!("{stem}-{}{}", self.next_id, extension))
    }

    fn set_destination(&mut self, id: u64, path: &Path) -> bool {
        let Some(entry) = self.entries.iter_mut().find(|entry| entry.id == id) else {
            return false;
        };
        if entry.status != "En curso" {
            return false;
        }
        entry.path = path.to_string_lossy().to_string();
        self.save();
        true
    }

    fn start(&mut self, tab_id: u32, url: String, path: PathBuf) {
        let entry = DownloadEntry {
            id: self.next_id,
            tab_id,
            url,
            path: path.to_string_lossy().to_string(),
            status: "En curso".into(),
            received_bytes: 0,
            total_bytes: 0,
            can_resume: false,
            operation_attached: false,
        };
        self.next_id = self.next_id.saturating_add(1);
        self.entries.push_front(entry);
        self.trim_finished();
        self.save();
    }

    fn apply_state(
        &mut self,
        id: u64,
        status: &str,
        path: Option<PathBuf>,
        received: u64,
        total: u64,
        can_resume: bool,
    ) {
        if let Some(entry) = self.entries.iter_mut().find(|entry| entry.id == id) {
            if let Some(path) = path {
                entry.path = path.to_string_lossy().to_string();
            }
            entry.status = status.to_string();
            entry.received_bytes = received;
            entry.total_bytes = total;
            entry.can_resume = status == "Pausada" || (status == "Interrumpida" && can_resume);
            if status == "Completada" && total > 0 {
                entry.received_bytes = total;
            }
            if status == "En curso" {
                entry.can_resume = false;
            }
            if !should_retain_download_operation(status, entry.can_resume) {
                self.operations.remove(&id);
            }
        }
        self.trim_finished();
        self.save();
    }

    fn trim_finished(&mut self) {
        while self.entries.len() > 50 {
            let oldest_finished = self.entries.iter().rposition(|entry| {
                entry.status != "En curso" && entry.status != "Pausada" && !entry.can_resume
            });
            if let Some(index) = oldest_finished {
                self.entries.remove(index);
            } else {
                // No se descartan descargas activas: es preferible superar el limite
                // temporalmente a perder su seguimiento.
                break;
            }
        }
    }

    fn save(&self) {
        let value = self.entries.iter().map(|entry| serde_json::json!({
            "id": entry.id, "tab_id": entry.tab_id, "url": entry.url, "path": entry.path, "status": entry.status,
            "received_bytes": entry.received_bytes, "total_bytes": entry.total_bytes, "can_resume": entry.can_resume,
        })).collect::<Vec<_>>();
        if let Ok(bytes) = serde_json::to_vec_pretty(&value) {
            let _ = atomic_write(&self.history_path, &bytes);
        }
    }

    fn snapshot(&self) -> Vec<serde_json::Value> {
        self.entries.iter().map(|entry| serde_json::json!({
            "id": entry.id, "tab_id": entry.tab_id, "url": entry.url, "path": entry.path, "name": Path::new(&entry.path).file_name().and_then(|v| v.to_str()).unwrap_or("Descarga"),
            "status": entry.status,
            "received": entry.received_bytes, "total": entry.total_bytes, "canResume": entry.can_resume,
            "percent": entry.received_bytes.saturating_mul(100).checked_div(entry.total_bytes).unwrap_or(0).min(100),
        })).collect()
    }

    fn active_id_for_download(&self, tab_id: u32, url: &str, path: &str) -> Option<u64> {
        let exact_path = self.entries.iter().find(|entry| {
            entry.tab_id == tab_id
                && entry.status == "En curso"
                && !entry.operation_attached
                && !path.is_empty()
                && entry.path == path
        });
        exact_path
            .or_else(|| {
                // DownloadStarting llega en serie en el hilo COM. Si no hay ruta,
                // se asigna la siguiente entrada aún no vinculada de esa URL.
                self.entries.iter().find(|entry| {
                    entry.tab_id == tab_id
                        && entry.status == "En curso"
                        && !entry.operation_attached
                        && entry.url == url
                })
            })
            .map(|entry| entry.id)
    }

    fn has_active_for_tab(&self, tab_id: u32) -> bool {
        self.entries.iter().any(|entry| {
            entry.tab_id == tab_id
                && (entry.status == "En curso" || entry.status == "Pausada" || entry.can_resume)
        })
    }
    fn has_active(&self) -> bool {
        self.entries.iter().any(|entry| {
            entry.status == "En curso" || entry.status == "Pausada" || entry.can_resume
        })
    }
    fn url_for(&self, id: u64) -> Option<String> {
        self.entries
            .iter()
            .find(|entry| entry.id == id)
            .map(|entry| entry.url.clone())
    }

    fn register_operation(&mut self, id: u64, operation: ICoreWebView2DownloadOperation) {
        self.operations.insert(id, operation);
        if let Some(entry) = self.entries.iter_mut().find(|entry| entry.id == id) {
            entry.operation_attached = true;
        }
    }

    #[cfg(test)]
    fn mark_operation_attached(&mut self, id: u64) {
        if let Some(entry) = self.entries.iter_mut().find(|entry| entry.id == id) {
            entry.operation_attached = true;
        }
    }

    fn pause(&mut self, id: u64) -> bool {
        let succeeded = self
            .operations
            .get(&id)
            .map(|operation| unsafe { operation.Pause().is_ok() })
            .unwrap_or(false);
        // StateChanged confirma la pausa; Pause() por sí solo no fija el estado.
        succeeded
    }

    fn resume(&mut self, id: u64) -> bool {
        let succeeded = self
            .operations
            .get(&id)
            .map(|operation| unsafe { operation.Resume().is_ok() })
            .unwrap_or(false);
        // StateChanged confirma el retorno a IN_PROGRESS; la operación se conserva.
        succeeded
    }

    fn cancel(&mut self, id: u64) -> bool {
        let succeeded = self
            .operations
            .get(&id)
            .map(|operation| unsafe { operation.Cancel().is_ok() })
            .unwrap_or(false);
        // Cancel() es asíncrono. StateChanged confirmará USER_CANCELED.
        succeeded
    }

    fn update_progress(&mut self, id: u64, received: u64, total: u64) {
        if let Some(entry) = self
            .entries
            .iter_mut()
            .find(|entry| entry.id == id && entry.status == "En curso")
        {
            entry.received_bytes = received;
            entry.total_bytes = total;
        }
    }

    fn path_for(&self, id: u64) -> Option<PathBuf> {
        self.entries
            .iter()
            .find(|entry| entry.id == id)
            .map(|entry| PathBuf::from(&entry.path))
    }

    fn clear_finished(&mut self) {
        self.entries.retain(|entry| {
            entry.status == "En curso" || entry.status == "Pausada" || entry.can_resume
        });
        self.save();
    }
}

fn attach_download_progress(
    view: &ICoreWebView2,
    store: Rc<RefCell<DownloadStore>>,
    pending_saves: Rc<RefCell<HashMap<u64, PendingDownloadSave>>>,
    tab_id: u32,
    proxy: tao::event_loop::EventLoopProxy<Msg>,
) -> windows_core::Result<()> {
    unsafe {
        let view4 = view.cast::<ICoreWebView2_4>()?;
        let progress_store = store.clone();
        let starting = DownloadStartingEventHandler::create(Box::new(move |_, args| {
            let Some(args) = args else { return Ok(()) };
            let operation = args.DownloadOperation()?;
            let mut uri = PWSTR::null();
            let mut result_path = PWSTR::null();
            operation.Uri(&mut uri)?;
            operation.ResultFilePath(&mut result_path)?;
            let url = webview2_com::take_pwstr(uri);
            let result_path = webview2_com::take_pwstr(result_path);
            let Some(download_id) = progress_store
                .try_borrow()
                .ok()
                .and_then(|store| store.active_id_for_download(tab_id, &url, &result_path))
            else {
                let name = Path::new(&result_path)
                    .file_name()
                    .map(|value| value.to_string_lossy().to_string())
                    .unwrap_or_else(|| "archivo".into());
                let _ = proxy.send_event(Msg::DownloadToast(
                    format!("Descarga iniciada: {name}"),
                    false,
                ));
                return Ok(());
            };
            if let Ok(mut store) = progress_store.try_borrow_mut() {
                store.register_operation(download_id, operation.clone());
            }

            // Los callbacks COM solo envían datos al event loop. No capturan el
            // DownloadStore para evitar ciclos de referencias con la operación.
            let bytes_proxy = proxy.clone();
            let bytes_handler =
                BytesReceivedChangedEventHandler::create(Box::new(move |sender, _| {
                    if let Some(operation) = sender {
                        let mut received = 0i64;
                        let mut total = 0i64;
                        operation.BytesReceived(&mut received)?;
                        operation.TotalBytesToReceive(&mut total)?;
                        let _ = bytes_proxy.send_event(Msg::DownloadProgress(
                            download_id,
                            received.max(0) as u64,
                            total.max(0) as u64,
                        ));
                    }
                    Ok(())
                }));
            let mut bytes_token = 0i64;
            operation.add_BytesReceivedChanged(&bytes_handler, &mut bytes_token)?;

            let state_proxy = proxy.clone();
            let state_handler = StateChangedEventHandler::create(Box::new(move |sender, _| {
                let Some(operation) = sender else {
                    return Ok(());
                };
                let mut state = COREWEBVIEW2_DOWNLOAD_STATE_IN_PROGRESS;
                operation.State(&mut state)?;
                let mut reason = COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_NONE;
                if state == COREWEBVIEW2_DOWNLOAD_STATE_INTERRUPTED {
                    operation.InterruptReason(&mut reason)?;
                }
                if let Some(status) = download_status_from_webview_state(state, reason) {
                    let mut path = PWSTR::null();
                    let mut received = 0i64;
                    let mut total = 0i64;
                    let mut can_resume = BOOL(0);
                    let _ = operation.ResultFilePath(&mut path);
                    let _ = operation.BytesReceived(&mut received);
                    let _ = operation.TotalBytesToReceive(&mut total);
                    if state == COREWEBVIEW2_DOWNLOAD_STATE_INTERRUPTED {
                        let _ = operation.CanResume(&mut can_resume);
                    }
                    let path = webview2_com::take_pwstr(path);
                    let path = if path.is_empty() {
                        None
                    } else {
                        Some(PathBuf::from(path))
                    };
                    let can_resume =
                        status == "Pausada" || (status == "Interrumpida" && can_resume.as_bool());
                    let _ = state_proxy.send_event(Msg::DownloadStateChanged(
                        download_id,
                        status.to_string(),
                        path,
                        received.max(0) as u64,
                        total.max(0) as u64,
                        can_resume,
                    ));
                }
                Ok(())
            }));
            let mut state_token = 0i64;
            operation.add_StateChanged(&state_handler, &mut state_token)?;

            // El callback COM termina primero; el selector se abre después desde
            // el event loop y el deferral mantiene la descarga pendiente.
            let deferral = args.GetDeferral()?;
            let pending = PendingDownloadSave {
                args: args.clone(),
                deferral: deferral.clone(),
                suggested_path: PathBuf::from(&result_path),
            };
            let inserted = pending_saves
                .try_borrow_mut()
                .map(|mut items| {
                    if let std::collections::hash_map::Entry::Vacant(entry) =
                        items.entry(download_id)
                    {
                        entry.insert(pending);
                        true
                    } else {
                        false
                    }
                })
                .unwrap_or(false);
            if !inserted {
                let _ = args.SetCancel(true);
                let _ = deferral.Complete();
                return Ok(());
            }
            if proxy.send_event(Msg::ChooseDownload(download_id)).is_err() {
                if let Ok(mut items) = pending_saves.try_borrow_mut() {
                    items.remove(&download_id);
                }
                let _ = args.SetCancel(true);
                let _ = deferral.Complete();
            }
            Ok(())
        }));
        let mut token = 0i64;
        view4.add_DownloadStarting(&starting, &mut token)
    }
}

fn should_retain_download_operation(status: &str, can_resume: bool) -> bool {
    status == "En curso" || status == "Pausada" || can_resume
}

fn download_status_from_webview_state(
    state: COREWEBVIEW2_DOWNLOAD_STATE,
    reason: COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON,
) -> Option<&'static str> {
    if state == COREWEBVIEW2_DOWNLOAD_STATE_IN_PROGRESS {
        Some("En curso")
    } else if state == COREWEBVIEW2_DOWNLOAD_STATE_COMPLETED {
        Some("Completada")
    } else if state == COREWEBVIEW2_DOWNLOAD_STATE_INTERRUPTED {
        if reason == COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_USER_PAUSED {
            Some("Pausada")
        } else if reason == COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_USER_CANCELED {
            Some("Cancelada")
        } else {
            Some("Interrumpida")
        }
    } else {
        None
    }
}

fn mute_and_pause_media(view: &WebView) {
    unsafe {
        if let Ok(core8) = view.webview().cast::<ICoreWebView2_8>() {
            let _ = core8.SetIsMuted(true);
        }
    }
    let _ = view.evaluate_script("(()=>{document.querySelectorAll('audio,video').forEach(m=>{try{m.pause();m.muted=true}catch(_){}})})()");
}

fn download_toast_script(message: &str, failed: bool) -> String {
    let message = serde_json::to_string(message).unwrap_or_else(|_| "\\\"Descarga\\\"".into());
    let border = if failed { "#d65b5b" } else { "#7b8798" };
    // Popover entra en el top layer del documento y puede superponerse al
    // elemento <video> que está en fullscreen, a diferencia de un z-index normal.
    format!(
        r#"(()=>{{const id='__fortune_download_toast';let host=document.getElementById(id);if(!host){{host=document.createElement('div');host.id=id;host.setAttribute('popover','manual');host.style.cssText='position:fixed;top:14px;right:14px;z-index:2147483647;pointer-events:none;border:0;padding:0;margin:0;background:transparent;overflow:visible';document.documentElement.appendChild(host);host.attachShadow({{mode:'open'}});try{{if(host.matches(':popover-open'))host.hidePopover();host.showPopover()}}catch(_){{}}}}else{{try{{if(host.matches(':popover-open'))host.hidePopover();host.showPopover()}}catch(_){{}}}}const root=host.shadowRoot;const item=document.createElement('div');item.textContent={message};item.style.cssText='font:13px Segoe UI, sans-serif;color:#f5f5f5;background:rgba(28,30,36,.96);border:1px solid {border};border-radius:9px;padding:10px 14px;box-shadow:0 5px 22px rgba(0,0,0,.35);margin-bottom:7px;max-width:340px;opacity:0;transform:translateY(-5px);transition:opacity .16s,transform .16s';root.appendChild(item);requestAnimationFrame(()=>{{item.style.opacity='1';item.style.transform='translateY(0)'}});setTimeout(()=>{{item.style.opacity='0';item.style.transform='translateY(-5px)';setTimeout(()=>item.remove(),180)}},3600)}})()"#
    )
}

fn open_downloads_folder(downloads_dir: &Path) {
    let _ = fs::create_dir_all(downloads_dir);
    let _ = Command::new("explorer.exe").arg(downloads_dir).spawn();
}

fn reveal_download(path: &Path) {
    if path.exists() {
        let select_arg = format!("/select,{}", path.display());
        let _ = Command::new("explorer.exe").arg(select_arg).spawn();
    } else if let Some(parent) = path.parent() {
        open_downloads_folder(parent);
    }
}

fn clear_selected_webview_data(
    view: &WebView,
    kinds: COREWEBVIEW2_BROWSING_DATA_KINDS,
) -> windows_core::Result<()> {
    unsafe {
        let core = view.webview().cast::<ICoreWebView2_13>()?;
        let profile = core.Profile()?.cast::<ICoreWebView2Profile2>()?;
        let completed = ClearBrowsingDataCompletedHandler::create(Box::new(move |_| Ok(())));
        profile.ClearBrowsingData(kinds, &completed)
    }
}

fn confirm_open_download(path: &Path) -> bool {
    let ext = path
        .extension()
        .and_then(|v| v.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if !matches!(
        ext.as_str(),
        "exe" | "msi" | "bat" | "cmd" | "ps1" | "com" | "scr" | "reg"
    ) {
        return true;
    }
    #[cfg(target_os = "windows")]
    {
        let text: Vec<u16> = format!(
            "Vas a abrir un archivo ejecutable o de comandos:\n{}\n\nÁbrelo solo si confías en su origen.",
            path.file_name().unwrap_or_default().to_string_lossy()
        )
        .encode_utf16()
        .chain([0])
        .collect();
        let caption: Vec<u16> = "Advertencia de seguridad — Fortune Browser"
            .encode_utf16()
            .chain([0])
            .collect();
        unsafe { MessageBoxW(0, text.as_ptr(), caption.as_ptr(), 0x24 | 0x100) == 6 }
    }
    #[cfg(not(target_os = "windows"))]
    {
        false
    }
}

fn search_home(_search: &str) -> &'static str {
    NEW_TAB_URL
}

fn search_url(search: &str, query: &str) -> String {
    let encoded = form_urlencoded::byte_serialize(query.as_bytes()).collect::<String>();
    let template = match search {
        "bing" => "https://www.bing.com/search?q=",
        "duckduckgo" => "https://duckduckgo.com/?q=",
        "startpage" => "https://www.startpage.com/sp/search?query=",
        "ecosia" => "https://www.ecosia.org/search?q=",
        "brave" => "https://search.brave.com/search?q=",
        _ => "https://www.google.com/search?q=",
    };
    format!("{template}{encoded}")
}

// WebView2 expone SourceChanged para cambios de Source y HistoryChanged
// para cambios del historial, incluidos los provocados por la History API.
// No se habilita ningún puente de mensajes desde la página hacia comandos nativos.
fn attach_source_tracking(
    view: &WebView,
    tab_id: u32,
    proxy: tao::event_loop::EventLoopProxy<Msg>,
) {
    let core = view.webview();
    unsafe {
        if let Ok(versioned) = core.cast::<ICoreWebView2_6>() {
            let source_proxy = proxy.clone();
            let source_handler =
                SourceChangedEventHandler::create(Box::new(move |sender, _args| {
                    if let Some(sender) = sender {
                        let mut source = PWSTR::null();
                        sender.Source(&mut source)?;
                        let url = webview2_com::take_pwstr(source);
                        if !url.is_empty() {
                            let _ = source_proxy.send_event(Msg::SourceUrl(tab_id, url));
                        }
                    }
                    Ok(())
                }));
            let mut token = 0;
            let _ = versioned.add_SourceChanged(&source_handler, &mut token);

            let history_proxy = proxy;
            let history_handler =
                HistoryChangedEventHandler::create(Box::new(move |sender, _args| {
                    if let Some(sender) = sender {
                        let mut source = PWSTR::null();
                        sender.Source(&mut source)?;
                        let url = webview2_com::take_pwstr(source);
                        if !url.is_empty() {
                            let _ = history_proxy.send_event(Msg::SourceUrl(tab_id, url));
                        }
                    }
                    Ok(())
                }));
            let mut history_token = 0;
            let _ = versioned.add_HistoryChanged(&history_handler, &mut history_token);
        }
    }
}

fn is_localhost_address(value: &str) -> bool {
    // Comprueba la autoridad completa, no solo el texto anterior a un puerto:
    // localhost/ruta y 127.0.0.1/ruta también deben ser direcciones locales.
    let authority = value.split(['/', '?', '#']).next().unwrap_or(value);
    authority == "localhost"
        || authority.starts_with("localhost:")
        || authority == "127.0.0.1"
        || authority.starts_with("127.0.0.1:")
}

fn to_url(input: &str, prefs: &Preferences) -> String {
    let value = input.trim();
    if value.starts_with("http://") || value.starts_with("https://") || value.starts_with("about:")
    {
        value.to_string()
    } else if is_localhost_address(value) {
        format!("http://{value}")
    } else if !value.chars().any(char::is_whitespace) && value.contains('.') {
        format!("https://{value}")
    } else {
        search_url(&prefs.search, value)
    }
}

static WA: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

// Pone la página por encima de la interfaz para que no tape el panel lateral.
fn raise(view: &WebView) {
    #[link(name = "user32")]
    extern "system" {
        fn SetWindowPos(
            h: *mut std::ffi::c_void,
            after: isize,
            x: i32,
            y: i32,
            cx: i32,
            cy: i32,
            flags: u32,
        ) -> i32;
    }
    let mut h = Default::default();
    unsafe {
        if view.controller().ParentWindow(&mut h).is_ok() {
            SetWindowPos(h.0, 0, 0, 0, 0, 0, 0x13);
        }
    }
}

// La pantalla completa oculta la interfaz salvo que se abra un panel que no sea WhatsApp.
static FULL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn rects(window: &Window, expanded: bool) -> (Rect, Rect) {
    let size: LogicalSize<f64> = window.inner_size().to_logical(window.scale_factor());
    let full = FULL.load(std::sync::atomic::Ordering::Relaxed);
    let bar_height = if full { 0.0 } else { BAR };
    if WA.load(std::sync::atomic::Ordering::Relaxed) {
        // Mismo ancho que el panel en ui.html: clamp(320px, 38vw, 460px).
        let side = (size.width * 0.38).clamp(320.0, 460.0);
        let rect = |x: f64, y: f64, w: f64, h: f64| Rect {
            position: LogicalPosition::new(x, y).into(),
            size: LogicalSize::new(w.max(0.0), h.max(0.0)).into(),
        };
        return (
            rect(0.0, 0.0, size.width, size.height),
            rect(
                side,
                bar_height,
                size.width - side,
                size.height - bar_height,
            ),
        );
    }
    let chrome_height = if full {
        0.0
    } else if expanded {
        EXPANDED_BAR
    } else {
        BAR
    };
    let make = |y: f64, height: f64| Rect {
        position: LogicalPosition::new(0.0, y).into(),
        size: LogicalSize::new(size.width, height).into(),
    };
    (
        make(0.0, chrome_height.min(size.height)),
        make(chrome_height, (size.height - chrome_height).max(0.0)),
    )
}

fn update_bounds(window: &Window, bar: &WebView, tabs: &[Tab], current: usize, expanded: bool) {
    let (top, body) = rects(window, expanded);
    let _ = bar.set_bounds(top);
    // Las pestañas ocultas conservan su geometría anterior; solo la vista activa
    // necesita bounds y orden Z. Al activarla se ajusta de nuevo en el cambio de tab.
    if let Some(view) = tabs.get(current).and_then(|tab| tab.view.as_ref()) {
        let _ = view.set_bounds(body);
        if WA.load(std::sync::atomic::Ordering::Relaxed) {
            raise(view);
        }
    }
}

// Los clics en la página activa cierran el desplegable mediante IPC, nunca por LostFocus.
const DOWNLOADS_PAGE_DISMISS_SCRIPT: &str = r#"document.addEventListener('pointerdown',()=>{try{window.ipc?.postMessage('downloads-page-pointerdown')}catch(_){}},true);"#;
// Solo actúa mientras se reproduce un anuncio; sin temporizadores.
const YT_SKIP: &str = r#"if(!window.__fy){window.__fy=1;document.addEventListener('timeupdate',e=>{const v=e.target;if(!v.closest('.ad-showing'))return;document.querySelector('.ytp-skip-ad-button,.ytp-ad-skip-button,.ytp-ad-skip-button-modern')?.click();if(isFinite(v.duration))v.currentTime=v.duration},true)}"#;

fn proton_popup_bounds(window: &Window, argument: &str) -> Rect {
    let values: Vec<f64> = argument
        .split_whitespace()
        .filter_map(|value| value.parse::<f64>().ok())
        .collect();
    let size: LogicalSize<f64> = window.inner_size().to_logical(window.scale_factor());
    let width = 360.0_f64.min((size.width - 16.0).max(220.0));
    let requested_x = values.first().copied().unwrap_or(size.width - width - 8.0);
    let requested_y = values.get(1).copied().unwrap_or(BAR - 4.0);
    let x = requested_x.clamp(8.0, (size.width - width - 8.0).max(8.0));
    let y = requested_y.clamp(8.0, (size.height - 180.0).max(8.0));
    // La extensión puede crecer hasta 620 DIP, pero nunca sale del área cliente.
    let height = 620.0_f64.min((size.height - y - 8.0).max(180.0));
    Rect {
        position: LogicalPosition::new(x, y).into(),
        size: LogicalSize::new(width, height).into(),
    }
}

fn downloads_popup_geometry(
    size: LogicalSize<f64>,
    requested_x: f64,
    requested_y: f64,
) -> (f64, f64, f64, f64) {
    // Coordenadas y dimensiones en DIP: Wry aplica el DPI al crear el Rect físico.
    let horizontal_margin = 8.0_f64.min(size.width.max(0.0) / 2.0);
    let vertical_margin = 8.0_f64.min(size.height.max(0.0) / 2.0);
    let width = (size.width - horizontal_margin * 2.0).clamp(0.0, 360.0);
    let x = requested_x.clamp(
        horizontal_margin,
        (size.width - width - horizontal_margin).max(horizontal_margin),
    );
    let minimum_height = 120.0_f64.min((size.height - vertical_margin * 2.0).max(0.0));
    let max_y = (size.height - vertical_margin - minimum_height).max(vertical_margin);
    let y = requested_y.clamp(vertical_margin, max_y);
    let available_height = (size.height - y - vertical_margin).max(0.0);
    let height = available_height.min(380.0).max(minimum_height);
    (x, y, width, height)
}

fn downloads_popup_bounds(window: &Window, argument: &str) -> Rect {
    let values: Vec<f64> = argument
        .split_whitespace()
        .filter_map(|value| value.parse::<f64>().ok())
        .filter(|value| value.is_finite())
        .collect();
    let size: LogicalSize<f64> = window.inner_size().to_logical(window.scale_factor());
    let requested_x = values.first().copied().unwrap_or(size.width - 368.0);
    let requested_y = values.get(1).copied().unwrap_or(BAR - 4.0);
    let (x, y, width, height) = downloads_popup_geometry(size, requested_x, requested_y);
    Rect {
        position: LogicalPosition::new(x, y).into(),
        size: LogicalSize::new(width, height).into(),
    }
}

fn build_downloads_popup_html(
    theme: &str,
    accent: &str,
    downloads: &[serde_json::Value],
) -> String {
    let config = serde_json::json!({
        "theme": theme,
        "accent": accent,
        "downloads": downloads,
    })
    .to_string()
    // El JSON se inserta en un <script>; neutraliza cierres de etiqueta en nombres/rutas.
    .replace('<', "\\u003c")
    .replace('>', "\\u003e")
    .replace('&', "\\u0026");
    include_str!("downloads_popup.html")
        .replace("/*__THEME_JS__*/", include_str!("theme.js"))
        .replace("__POPUP_CONFIG__", &config)
}

fn tab_record(tab: &Tab) -> serde_json::Value {
    serde_json::json!({
        "id": tab.id,
        "title": &tab.title,
        "favicon": &tab.favicon_uri,
        "url": &tab.url,
        "pinned": tab.pinned,
        "audioPlaying": tab.audio_playing,
        "muted": tab.muted,
    })
}

fn refresh_new_tabs(tabs: &[Tab], prefs: &Preferences) {
    let html = build_new_tab_html(prefs);
    for tab in tabs.iter().filter(|tab| tab.url == NEW_TAB_URL) {
        if let Some(view) = tab.view.as_ref() {
            let _ = view.load_html(&html);
        }
    }
}

fn main() {
    std::panic::set_hook(Box::new(|info| {
        report_startup_failure(&format!("Fallo interno de Fortune Browser: {info}"));
    }));
    if let Err(error) = run() {
        report_startup_failure(&format!("No se pudo iniciar Fortune Browser: {error}"));
        std::process::exit(1);
    }
}

fn report_startup_failure(message: &str) {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let directory = base.join("Fortune");
    let _ = fs::create_dir_all(&directory);
    let log_path = directory.join("startup.log");
    // Solo se registra una categoría fija; nunca texto del error, URL, ruta, usuario
    // ni contenido de páginas. También sanea archivos heredados de versiones previas.
    let category = if message.contains("No se pudo iniciar") {
        "startup"
    } else if message.contains("Fallo interno") {
        "panic"
    } else {
        "application"
    };
    let _ = atomic_write(&log_path, format!("event={category}\n").as_bytes());
    #[cfg(target_os = "windows")]
    unsafe {
        let text: Vec<u16> = message
            .chars()
            .take(1800)
            .collect::<String>()
            .encode_utf16()
            .chain([0])
            .collect();
        let caption: Vec<u16> = "Fortune Browser — error de inicio"
            .encode_utf16()
            .chain([0])
            .collect();
        let _ = MessageBoxW(0, text.as_ptr(), caption.as_ptr(), 0x10 | 0x10000);
    }
}

fn validated_launch_url(argument: &str) -> Option<String> {
    if argument.len() > 2048 {
        return None;
    }
    let parsed = Url::parse(argument).ok()?;
    if matches!(parsed.scheme(), "http" | "https") {
        Some(parsed.to_string())
    } else {
        None
    }
}

fn command_line_urls() -> Vec<String> {
    std::env::args()
        .skip(1)
        .filter_map(|argument| validated_launch_url(&argument))
        .take(8)
        .collect()
}

#[cfg(target_os = "windows")]
struct SingleInstance {
    mutex: *mut std::ffi::c_void,
}

#[cfg(target_os = "windows")]
impl SingleInstance {
    fn acquire() -> std::io::Result<Option<Self>> {
        use std::{ffi::c_void, os::windows::ffi::OsStrExt};
        #[link(name = "kernel32")]
        extern "system" {
            fn CreateMutexW(
                attributes: *mut c_void,
                initial_owner: i32,
                name: *const u16,
            ) -> *mut c_void;
            fn GetLastError() -> u32;
            fn CloseHandle(handle: *mut c_void) -> i32;
        }
        const ERROR_ALREADY_EXISTS: u32 = 183;
        let name: Vec<u16> = std::ffi::OsStr::new("Local\\FortuneBrowser-Instance")
            .encode_wide()
            .chain([0])
            .collect();
        let handle = unsafe { CreateMutexW(std::ptr::null_mut(), 0, name.as_ptr()) };
        if handle.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            let urls = command_line_urls();
            let _ = Self::forward(&urls);
            unsafe {
                CloseHandle(handle);
            }
            return Ok(None);
        }
        Ok(Some(Self { mutex: handle }))
    }

    fn forward(urls: &[String]) -> std::io::Result<()> {
        use std::{ffi::c_void, os::windows::ffi::OsStrExt, time::Duration};
        #[link(name = "kernel32")]
        extern "system" {
            fn WaitNamedPipeW(name: *const u16, timeout: u32) -> i32;
            fn CreateFileW(
                name: *const u16,
                access: u32,
                share: u32,
                security: *mut c_void,
                creation: u32,
                flags: u32,
                template: *mut c_void,
            ) -> *mut c_void;
            fn WriteFile(
                file: *mut c_void,
                buffer: *const c_void,
                size: u32,
                written: *mut u32,
                overlapped: *mut c_void,
            ) -> i32;
            fn CloseHandle(handle: *mut c_void) -> i32;
        }
        let name: Vec<u16> = std::ffi::OsStr::new(r"\\.\pipe\FortuneBrowser-Instance")
            .encode_wide()
            .chain([0])
            .collect();
        let mut payload = if urls.is_empty() {
            String::from("activate\n")
        } else {
            urls.join("\n")
        };
        payload.push('\n');
        if payload.len() > 16_000 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "Too many URLs",
            ));
        }
        let mut handle = std::ptr::null_mut();
        for _ in 0..10 {
            if unsafe { WaitNamedPipeW(name.as_ptr(), 500) } != 0 {
                handle = unsafe {
                    CreateFileW(
                        name.as_ptr(),
                        0x40000000,
                        0,
                        std::ptr::null_mut(),
                        3,
                        0,
                        std::ptr::null_mut(),
                    )
                };
                if !handle.is_null() && handle as isize != -1 {
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        if handle.is_null() || handle as isize == -1 {
            return Err(std::io::Error::last_os_error());
        }
        let mut written = 0u32;
        let result = unsafe {
            WriteFile(
                handle,
                payload.as_ptr().cast(),
                payload.len() as u32,
                &mut written,
                std::ptr::null_mut(),
            )
        };
        unsafe {
            CloseHandle(handle);
        }
        if result == 0 || written as usize != payload.len() {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }

    fn start_pipe(&self, proxy: tao::event_loop::EventLoopProxy<Msg>) {
        use std::{ffi::c_void, os::windows::ffi::OsStrExt};
        #[link(name = "kernel32")]
        extern "system" {
            fn CreateNamedPipeW(
                name: *const u16,
                open_mode: u32,
                pipe_mode: u32,
                max_instances: u32,
                out_size: u32,
                in_size: u32,
                timeout: u32,
                security: *mut c_void,
            ) -> *mut c_void;
            fn ConnectNamedPipe(pipe: *mut c_void, overlapped: *mut c_void) -> i32;
            fn ReadFile(
                pipe: *mut c_void,
                buffer: *mut c_void,
                size: u32,
                read: *mut u32,
                overlapped: *mut c_void,
            ) -> i32;
            fn DisconnectNamedPipe(pipe: *mut c_void) -> i32;
            fn CloseHandle(handle: *mut c_void) -> i32;
        }
        let name: Vec<u16> = std::ffi::OsStr::new(r"\\.\pipe\FortuneBrowser-Instance")
            .encode_wide()
            .chain([0])
            .collect();
        std::thread::spawn(move || loop {
            let pipe = unsafe {
                CreateNamedPipeW(
                    name.as_ptr(),
                    0x1,
                    0x4 | 0x2,
                    1,
                    16_384,
                    16_384,
                    0,
                    std::ptr::null_mut(),
                )
            };
            if pipe.is_null() || pipe as isize == -1 {
                std::thread::sleep(std::time::Duration::from_secs(1));
                continue;
            }
            let connected = unsafe { ConnectNamedPipe(pipe, std::ptr::null_mut()) };
            if connected != 0 {
                let mut buffer = vec![0u8; 16_384];
                let mut read = 0u32;
                if unsafe {
                    ReadFile(
                        pipe,
                        buffer.as_mut_ptr().cast(),
                        buffer.len() as u32,
                        &mut read,
                        std::ptr::null_mut(),
                    )
                } != 0
                {
                    let payload = String::from_utf8_lossy(&buffer[..read as usize]);
                    for line in payload.lines().take(8) {
                        let Ok(url) = Url::parse(line.trim()) else {
                            continue;
                        };
                        if matches!(url.scheme(), "http" | "https") {
                            let _ = proxy.send_event(Msg::Open(url.to_string()));
                        }
                    }
                }
            }
            unsafe {
                DisconnectNamedPipe(pipe);
                CloseHandle(pipe);
            }
        });
    }
}

#[cfg(not(target_os = "windows"))]
struct SingleInstance;

#[cfg(not(target_os = "windows"))]
impl SingleInstance {
    fn acquire() -> std::io::Result<Option<Self>> {
        Ok(Some(Self))
    }
    fn start_pipe(&self, _proxy: tao::event_loop::EventLoopProxy<Msg>) {}
}

#[cfg(target_os = "windows")]
impl Drop for SingleInstance {
    fn drop(&mut self) {
        #[link(name = "kernel32")]
        extern "system" {
            fn CloseHandle(handle: *mut std::ffi::c_void) -> i32;
        }
        unsafe {
            CloseHandle(self.mutex);
        }
    }
}

fn stop_find_session(find: &ICoreWebView2Find, tokens: (i64, i64)) {
    unsafe {
        let _ = find.remove_MatchCountChanged(tokens.0);
        let _ = find.remove_ActiveMatchIndexChanged(tokens.1);
        let _ = find.Stop();
    }
}

fn start_native_find(
    view: &WebView,
    tab_id: u32,
    term: &str,
    proxy: tao::event_loop::EventLoopProxy<Msg>,
) -> Option<(ICoreWebView2Find, i64, i64)> {
    unsafe {
        let core = view.webview().cast::<ICoreWebView2_28>().ok()?;
        let find = core.Find().ok()?;
        let environment = view
            .environment()
            .cast::<ICoreWebView2Environment15>()
            .ok()?;
        let options = environment.CreateFindOptions().ok()?;
        let wide: Vec<u16> = term.encode_utf16().chain([0]).collect();
        options.SetFindTerm(PCWSTR(wide.as_ptr())).ok()?;
        options.SetShouldHighlightAllMatches(true).ok()?;
        options.SetShouldMatchWord(false).ok()?;
        options.SetIsCaseSensitive(false).ok()?;
        options.SetSuppressDefaultFindDialog(true).ok()?;

        let count_proxy = proxy.clone();
        let count_handler =
            FindMatchCountChangedEventHandler::create(Box::new(move |sender, _| {
                if let Some(sender) = sender {
                    let mut total = 0;
                    let mut active = 0;
                    sender.MatchCount(&mut total)?;
                    sender.ActiveMatchIndex(&mut active)?;
                    let _ = count_proxy.send_event(Msg::FindCount(tab_id, active, total));
                }
                Ok(())
            }));
        let index_proxy = proxy.clone();
        let index_handler =
            FindActiveMatchIndexChangedEventHandler::create(Box::new(move |sender, _| {
                if let Some(sender) = sender {
                    let mut total = 0;
                    let mut active = 0;
                    sender.MatchCount(&mut total)?;
                    sender.ActiveMatchIndex(&mut active)?;
                    let _ = index_proxy.send_event(Msg::FindCount(tab_id, active, total));
                }
                Ok(())
            }));
        let mut count_token = 0i64;
        let mut index_token = 0i64;
        find.add_MatchCountChanged(&count_handler, &mut count_token)
            .ok()?;
        if let Err(error) = find.add_ActiveMatchIndexChanged(&index_handler, &mut index_token) {
            let _ = find.remove_MatchCountChanged(count_token);
            let _ = error;
            return None;
        }
        let start_proxy = proxy;
        let start_find = find.clone();
        let completed = FindStartCompletedHandler::create(Box::new(move |result| {
            if result.is_ok() {
                let mut total = 0;
                let mut active = 0;
                start_find.MatchCount(&mut total)?;
                start_find.ActiveMatchIndex(&mut active)?;
                let _ = start_proxy.send_event(Msg::FindCount(tab_id, active, total));
            }
            Ok(())
        }));
        if find.Start(&options, &completed).is_err() {
            let _ = find.remove_MatchCountChanged(count_token);
            let _ = find.remove_ActiveMatchIndexChanged(index_token);
            let _ = find.Stop();
            return None;
        }
        Some((find, count_token, index_token))
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let Some(instance) = SingleInstance::acquire()? else {
        return Ok(());
    };
    let startup_urls = command_line_urls();
    let data_dir = PathBuf::from(std::env::var("LOCALAPPDATA")?).join("Fortune");
    fs::create_dir_all(&data_dir)?;

    let state = Rc::new(RefCell::new(shield::Shield::load(&data_dir)));
    let mut loaded_preferences = Preferences::load(&data_dir);
    let profiles = Rc::new(RefCell::new(ProfileStore::load(
        &data_dir,
        &mut loaded_preferences,
    )));
    let preferences = Rc::new(RefCell::new(loaded_preferences));
    let downloads = Rc::new(RefCell::new(DownloadStore::load(&data_dir)));
    let browser_data = Rc::new(RefCell::new(BrowserData::load(&data_dir)));
    let events = EventLoopBuilder::<Msg>::with_user_event().build();
    instance.start_pipe(events.create_proxy());
    let filter_update_dir = data_dir.clone();
    let filter_update_proxy = events.create_proxy();
    std::thread::spawn(move || {
        if shield::update_filter_lists(&filter_update_dir).unwrap_or(false) {
            let _ = filter_update_proxy.send_event(Msg::FiltersUpdated);
        }
    });
    let window_icon = load_window_icon(&data_dir);
    let saved_window = load_window_state(&data_dir);
    let (window_width, window_height) = saved_window.map(|v| (v.2, v.3)).unwrap_or((1100.0, 720.0));
    let mut window_builder = WindowBuilder::new()
        .with_title("Fortune Browser")
        .with_inner_size(LogicalSize::new(window_width, window_height))
        .with_min_inner_size(LogicalSize::new(720.0, 480.0))
        .with_window_icon(window_icon);
    if let Some((x, y, _, _, _)) = saved_window {
        window_builder = window_builder.with_position(LogicalPosition::new(x, y));
    }
    let window = window_builder.build(&events)?;
    if saved_window.is_some_and(|state| state.4) {
        window.set_maximized(true);
    }
    win::style_native_window(&window);
    #[cfg(target_os = "windows")]
    window.set_taskbar_icon(load_window_icon(&data_dir));

    let (top, body) = rects(&window, false);
    // Un único WebContext / perfil compartido por la interfaz y todas las pestañas.
    let mut context = WebContext::new(Some(data_dir.join("perfil")));
    let ui_proxy = events.create_proxy();
    let bar_ipc_proxy = ui_proxy.clone();
    let profile_avatar_path = data_dir.join("profile-avatar.webp");
    let profile_avatars_dir = data_dir.join("profiles");
    let local = proxy::start()?;
    let args = format!("--disable-features=msWebOOUI,msPdfOOUI --proxy-server=http://127.0.0.1:{local} --disable-quic --force-webrtc-ip-handling-policy=disable_non_proxied_udp");
    let tab_args = args.clone();
    wa::PROXY.store(local, std::sync::atomic::Ordering::SeqCst);
    let wa_proxy = ui_proxy.clone();
    let wa_cmd = wa::relay(data_dir.join("wa-tmp"), move |js| {
        let _ = wa_proxy.send_event(Msg::Wa(js));
    });
    let extensions_dir = std::env::current_exe()?
        .parent()
        .ok_or("No se pudo resolver la carpeta de Fortune")?
        .join("extensions");
    let bar = WebViewBuilder::new_with_web_context(&mut context)
        .with_bounds(top)
        .with_custom_protocol("fortune".into(), move |_, request| {
            let dir = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join("wa"))).unwrap_or_default();
            let path = request.uri().path();
            let (kind, body) = match path {
                // Cuerpos binarios del relé: se entregan una sola vez, sin pasarlos por texto.
                p if p.starts_with("/wa-res/") => ("application/octet-stream", p[8..].parse().ok().and_then(wa::take).unwrap_or_default()),
                "/theme.js" => ("text/javascript", include_bytes!("theme.js").to_vec()),
                "/wa.js" => ("text/javascript", std::fs::read(dir.join("wa.js")).unwrap_or_default()),
                "/wa.wasm" => ("application/wasm", std::fs::read(dir.join("wa.wasm")).unwrap_or_default()),
                "/profile-avatar" => ("image/webp", std::fs::read(&profile_avatar_path).unwrap_or_default()),
                p if p.starts_with("/profile-avatar/") => {
                    let id = p.trim_start_matches("/profile-avatar/");
                    let valid = id.strip_prefix("profile-").is_some_and(|suffix| !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit()));
                    let bytes = if valid { std::fs::read(profile_avatars_dir.join(format!("{id}.webp"))).unwrap_or_default() } else { Vec::new() };
                    ("image/webp", bytes)
                }
                _ => ("text/html; charset=utf-8", include_bytes!("ui.html").to_vec()),
            };
            wry::http::Response::builder().header("Content-Type", kind)
                .header("Content-Security-Policy", "default-src 'self'; script-src 'self' 'unsafe-inline' 'wasm-unsafe-eval'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob: https: http:; media-src 'self' blob:")
                .body(std::borrow::Cow::from(body)).unwrap()
        })
        .with_url("fortune://localhost/")
        .with_additional_browser_args(&args)
        .with_browser_extensions_enabled(true)
        .with_extensions_path(extensions_dir)
        .with_ipc_handler(move |request| {
            let body = request.into_body();
            if let Some(cmd) = body.strip_prefix("wa ") { wa_cmd(cmd); } else { let _ = bar_ipc_proxy.send_event(Msg::Ui(body)); }
        })
        .build_as_child(&window)?;
    win::attach(&bar, win::BAR_ID, events.create_proxy())?;

    let native_proxy = events.create_proxy();
    let mut windows = win::Windows::default();
    // Vista WebView2 flotante, alojada dentro de la ventana principal como desplegable.
    // Reutiliza el entorno/perfil que ya tiene instalada la extensión Proton.
    let mut proton_popup: Option<WebView> = None;
    // El panel de descargas es una WebView hija efímera e independiente.
    let mut downloads_popup: Option<WebView> = None;
    // Some(estaba_maximizada) mientras se está en pantalla completa.
    let mut fullscreen: Option<bool> = None;
    let proxy = events.create_proxy();
    let permission_proxy = proxy.clone();
    let pending_download_saves: Rc<RefCell<HashMap<u64, PendingDownloadSave>>> =
        Rc::new(RefCell::new(HashMap::new()));
    let pending_saves_for_tabs = pending_download_saves.clone();
    // Conserva una copia para los callbacks del desplegable fuera de make_tab.
    let proton_popup_proxy = proxy.clone();
    let downloads_popup_proxy = proxy.clone();
    let downloads_popup_active = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let page_downloads_popup_active = downloads_popup_active.clone();
    let proton_popup_active = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let page_proton_popup_active = proton_popup_active.clone();
    let shield_panel_active = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let page_shield_panel_active = shield_panel_active.clone();
    let shared_state = state.clone();
    let shared_downloads = downloads.clone();
    let shared_preferences = preferences.clone();
    let mut make_tab = move |parent: &Window,
                             id: u32,
                             url: &str,
                             area: Rect|
          -> Result<WebView, Box<dyn std::error::Error>> {
        let (p_nav, p_title, p_open, p_blocked, p_finished, p_download_start) = (
            proxy.clone(),
            proxy.clone(),
            proxy.clone(),
            proxy.clone(),
            proxy.clone(),
            proxy.clone(),
        );
        let page_pointer_proxy = proxy.clone();
        let page_cosmetic_proxy = proxy.clone();
        let page_escape_proxy = proxy.clone();
        let page_popup_active = page_downloads_popup_active.clone();
        let page_proton_active = page_proton_popup_active.clone();
        let page_shield_active = page_shield_panel_active.clone();
        let nav_state = shared_state.clone();
        let download_store_start = shared_downloads.clone();
        let page_pending_download_saves = pending_saves_for_tabs.clone();
        let is_new_tab = url == NEW_TAB_URL;
        let mut builder = WebViewBuilder::new_with_web_context(&mut context)
            .with_additional_browser_args(&tab_args)
            .with_bounds(area)
            .with_hotkeys_zoom(true)
            // Todas las vistas comparten el mismo WebContext/perfil que la barra.
            // WebView2 exige que AreBrowserExtensionsEnabled tenga el mismo valor
            // para cada vista que reutiliza ese directorio de datos.
            .with_browser_extensions_enabled(true)
            .with_initialization_script(DOWNLOADS_PAGE_DISMISS_SCRIPT)
            .with_ipc_handler(move |request| {
                let body = request.into_body();
                if body == "downloads-page-pointerdown" {
                    let _ = page_pointer_proxy.send_event(Msg::DownloadsPopupDismiss);
                    let _ = page_pointer_proxy.send_event(Msg::ProtonDismiss);
                    if page_shield_active.load(std::sync::atomic::Ordering::SeqCst) {
                        let _ = page_pointer_proxy.send_event(Msg::Ui("panel-page-dismiss".into()));
                    }
                } else if let Some(payload) = body.strip_prefix("cosmetic-probe ") {
                    if payload.len() <= 12_000 {
                        let _ = page_cosmetic_proxy
                            .send_event(Msg::CosmeticProbe(id, payload.to_string()));
                    }
                }
            });
        if is_new_tab {
            let html = build_new_tab_html(&shared_preferences.borrow());
            builder = builder.with_html(html);
        }
        let page = builder
            .with_navigation_handler(move |url| {
                // Wry implementa with_html() mediante about:blank/data:text/html;base64.
                // No son destinos navegables del usuario ni deben aparecer como una URL ilegible.
                let internal_document = url == "about:blank" || url.starts_with("data:text/html");
                if !internal_document {
                    if let Ok(mut shield) = nav_state.try_borrow_mut() {
                        shield.reset_page(id, &url);
                    }
                    let _ = p_nav.send_event(Msg::Url(id, url));
                }
                true
            })
            .with_on_page_load_handler(move |event, url| {
                if matches!(event, PageLoadEvent::Finished) {
                    let _ = p_finished.send_event(Msg::Loaded(id, url));
                }
            })
            .with_document_title_changed_handler(move |title| {
                let _ = p_title.send_event(Msg::Title(id, title));
            })
            .with_download_started_handler(move |url, path| {
                let _ = p_download_start.send_event(Msg::DownloadStarted(id));
                let destination = download_store_start.borrow().destination(&url, path);
                *path = destination.clone();
                download_store_start
                    .borrow_mut()
                    .start(id, url, destination.clone());
                let _ = p_download_start.send_event(Msg::DownloadsChanged);
                true
            })
            .build_as_child(parent)?;

        // Atajos nativos: también funcionan con el foco dentro del documento WebView2.
        unsafe {
            #[link(name = "user32")]
            extern "system" {
                fn GetKeyState(key: i32) -> i16;
            }
            let controller = page.controller();
            let downloads_active = page_popup_active.clone();
            let proton_active = page_proton_active.clone();
            let shield_active = page_shield_panel_active.clone();
            let command_proxy = page_escape_proxy.clone();
            let mut token = Default::default();
            let handler = AcceleratorKeyPressedEventHandler::create(Box::new(move |_, args| {
                let Some(args) = args else { return Ok(()) };
                let mut kind = COREWEBVIEW2_KEY_EVENT_KIND::default();
                let mut key = 0u32;
                args.KeyEventKind(&mut kind)?;
                args.VirtualKey(&mut key)?;
                if kind != COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN {
                    return Ok(());
                }
                if key == 0x1B {
                    let d = downloads_active.load(std::sync::atomic::Ordering::SeqCst);
                    let p = proton_active.load(std::sync::atomic::Ordering::SeqCst);
                    let s = shield_active.load(std::sync::atomic::Ordering::SeqCst);
                    if d || p || s {
                        args.SetHandled(true)?;
                        if d {
                            let _ = command_proxy.send_event(Msg::DownloadsPopupDismiss);
                        }
                        if p {
                            let _ = command_proxy.send_event(Msg::ProtonDismiss);
                        }
                        if s {
                            let _ = command_proxy.send_event(Msg::Ui("panel-page-dismiss".into()));
                        }
                        return Ok(());
                    }
                }
                let ctrl = GetKeyState(0x11) < 0;
                let shift = GetKeyState(0x10) < 0;
                if let Some(command) = browser_shortcut_command(key, ctrl, shift) {
                    args.SetHandled(true)?;
                    let _ = command_proxy.send_event(Msg::Ui(command));
                }
                Ok(())
            }));
            let _ = controller.add_AcceleratorKeyPressed(&handler, &mut token);
        }

        {
            let audio_proxy = proxy.clone();
            let handler = webview2_com::IsDocumentPlayingAudioChangedEventHandler::create(
                Box::new(move |sender, _| {
                    if let Some(sender) = sender {
                        let core = sender.cast::<ICoreWebView2_8>()?;
                        let mut playing = BOOL(0);
                        unsafe {
                            core.IsDocumentPlayingAudio(&mut playing)?;
                        }
                        let _ = audio_proxy.send_event(Msg::AudioState(id, playing.as_bool()));
                    }
                    Ok(())
                }),
            );
            if let Ok(core) = page.webview().cast::<ICoreWebView2_8>() {
                let mut token = 0i64;
                let _ = unsafe { core.add_IsDocumentPlayingAudioChanged(&handler, &mut token) };
            }
        }
        {
            // WebView2 informa la URL del favicon a través de ICoreWebView2_15.
            // Solo se exponen recursos HTTP(S) seguros al HTML de la barra.
            let favicon_proxy = proxy.clone();
            let handler = FaviconChangedEventHandler::create(Box::new(move |sender, _| {
                if let Some(sender) = sender {
                    let core = sender.cast::<ICoreWebView2_15>()?;
                    let mut raw_uri = PWSTR::null();
                    unsafe {
                        core.FaviconUri(&mut raw_uri)?;
                    }
                    let raw_uri = webview2_com::take_pwstr(raw_uri);
                    let favicon = safe_favicon_uri(&raw_uri);
                    let _ = favicon_proxy.send_event(Msg::FaviconChanged(id, favicon));
                }
                Ok(())
            }));
            if let Ok(core) = page.webview().cast::<ICoreWebView2_15>() {
                let mut token = 0i64;
                let _ = unsafe { core.add_FaviconChanged(&handler, &mut token) };
            }
        }
        unsafe {
            let failure_proxy = proxy.clone();
            let handler = webview2_com::ProcessFailedEventHandler::create(Box::new(move |_, _| {
                let _ = failure_proxy.send_event(Msg::ProcessFailed(id));
                Ok(())
            }));
            let mut token = 0i64;
            let _ = page.webview().add_ProcessFailed(&handler, &mut token);
        }
        shield::attach(
            &page.environment(),
            &page.webview(),
            shared_state.clone(),
            id,
            move || {
                let _ = p_blocked.send_event(Msg::Count);
            },
        )?;
        win::attach(&page, id, p_open)?;
        attach_source_tracking(&page, id, proxy.clone());
        let _ = attach_download_progress(
            &page.webview(),
            shared_downloads.clone(),
            page_pending_download_saves,
            id,
            proxy.clone(),
        );
        if !is_new_tab {
            page.load_url(url)?;
        }
        Ok(page)
    };

    let home = search_home(&preferences.borrow().search).to_string();
    let restored = if preferences.borrow().restore_session {
        load_session(&data_dir)
    } else {
        (Vec::new(), 0)
    };
    let mut tabs = if restored.0.is_empty() {
        vec![Tab {
            id: 0,
            url: home.clone(),
            title: "Nueva pestaña".into(),
            favicon_uri: None,
            pinned: false,
            audio_playing: false,
            muted: false,
            view: None,
            used: 0,
        }]
    } else {
        restored
            .0
            .into_iter()
            .enumerate()
            .map(|(i, (url, title, pinned, muted))| Tab {
                id: i as u32,
                url,
                title,
                favicon_uri: None,
                pinned,
                audio_playing: false,
                muted,
                view: None,
                used: 0,
            })
            .collect::<Vec<_>>()
    };
    let mut current = restored.1.min(tabs.len().saturating_sub(1));
    let mut next_id = tabs
        .iter()
        .map(|t| t.id)
        .max()
        .unwrap_or(0)
        .saturating_add(1);
    let has_startup_urls = !startup_urls.is_empty();
    for url in startup_urls {
        if tabs.len() == 1 && tabs[0].url == NEW_TAB_URL && tabs[0].view.is_none() {
            tabs[0].url = url;
        } else {
            let id = next_id;
            next_id = next_id.saturating_add(1);
            tabs.push(Tab {
                id,
                url,
                title: "Nueva pestaña".into(),
                favicon_uri: None,
                pinned: false,
                audio_playing: false,
                muted: false,
                view: None,
                used: 0,
            });
        }
    }
    if has_startup_urls && !tabs.is_empty() {
        current = tabs.len() - 1;
    }
    let mut clock = 0u64;
    let mut committed_urls: HashMap<u32, String> =
        tabs.iter().map(|tab| (tab.id, tab.url.clone())).collect();
    let active_url = tabs[current].url.clone();
    let active_id = tabs[current].id;
    tabs[current].view = Some(make_tab(&window, active_id, &active_url, body)?);
    if tabs[current].muted {
        if let Some(view) = tabs[current].view.as_ref() {
            if let Ok(core) = view.webview().cast::<ICoreWebView2_8>() {
                let _ = unsafe { core.SetIsMuted(true) };
            }
        }
    }
    let mut detached_download_tabs: Vec<(u32, WebView)> = Vec::new();
    let mut closed_tabs: Vec<(String, String)> = Vec::new();
    let mut cosmetic_probe_at: HashMap<u32, Instant> = HashMap::new();
    let mut panel = {
        let prefs = preferences.borrow();
        if prefs.profile_name.is_empty() && !prefs.profile_prompt_dismissed {
            "profile".to_string()
        } else {
            String::new()
        }
    };
    let mut find_query = String::new();
    let mut find_sessions: HashMap<u32, (ICoreWebView2Find, i64, i64)> = HashMap::new();
    let mut last_shield_refresh = Instant::now();
    let mut count_refresh_pending = false;
    let mut last_download_refresh = Instant::now();
    let mut download_refresh_pending = false;

    let mut loading = std::collections::HashSet::<u32>::new();
    events.run(move |event, target, control_flow| {
        *control_flow = if download_refresh_pending {
            ControlFlow::WaitUntil(last_download_refresh + Duration::from_millis(250))
        } else {
            ControlFlow::Wait
        };
        let previous_id = tabs[current].id;

        match event {
            Event::LoopDestroyed => {
                if let Ok(mut pending) = pending_download_saves.try_borrow_mut() {
                    for (_, save) in pending.drain() {
                        let _ = unsafe { save.args.SetCancel(true) };
                        let _ = unsafe { save.deferral.Complete() };
                    }
                }
                downloads_popup.take();
                downloads_popup_active.store(false, std::sync::atomic::Ordering::SeqCst);
                proton_popup_active.store(false, std::sync::atomic::Ordering::SeqCst);
                windows.clear();
                return;
            }
            Event::NewEvents(StartCause::ResumeTimeReached { .. }) => {
                if count_refresh_pending && panel == "shield" {
                    count_refresh_pending = false;
                    last_shield_refresh = Instant::now();
                } else if download_refresh_pending {
                    download_refresh_pending = false;
                    last_download_refresh = Instant::now();
                } else {
                    return;
                }
            }
            // Primero las emergentes: cerrarlas o redimensionarlas no afecta a la principal.
            Event::WindowEvent { window_id, event, .. } if window_id != window.id() => {
                if let Some(id) = windows.find(window_id) {
                    match event {
                        WindowEvent::CloseRequested => windows.close(id, &window),
                        WindowEvent::Focused(true) => windows.focus(id),
                        _ => {}
                    }
                }
                return;
            }
            Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => {
                if downloads.borrow().has_active() {
                    #[cfg(target_os = "windows")]
                    {
                        let text: Vec<u16> = "Hay descargas activas o pausadas. Si cierras Fortune, pueden interrumpirse. ¿Deseas salir de todos modos?"
                            .encode_utf16()
                            .chain([0])
                            .collect();
                        let caption: Vec<u16> = "Fortune Browser".encode_utf16().chain([0]).collect();
                        let answer = unsafe {
                            MessageBoxW(window.hwnd(), text.as_ptr(), caption.as_ptr(), 0x24 | 0x100)
                        };
                        if answer!=6{return;}
                    }
                }
                if preferences.borrow().restore_session { save_session(&data_dir,&tabs,current); }
                else { let _=fs::remove_file(data_dir.join("session.json")); }
                save_window_state(&window,&data_dir);
                windows.clear();*control_flow=ControlFlow::Exit;return;
            }
            Event::WindowEvent { event: WindowEvent::Resized(size), .. } => {
                // En Windows una ventana minimizada informa un área cliente de 0×0.
                if window.is_minimized() || size.width == 0 || size.height == 0 {
                    if downloads_popup.take().is_some() {
                        downloads_popup_active.store(false, std::sync::atomic::Ordering::SeqCst);
                        let _ = bar.evaluate_script("window.downloadsPopupClosed()");
                    }
                    if proton_popup_active.swap(false, std::sync::atomic::Ordering::SeqCst) {
                        if let Some(view) = proton_popup.as_ref() { let _ = view.set_visible(false); }
                        let _ = bar.evaluate_script("window.protonPopupClosed()");
                    }
                }
                update_bounds(&window, &bar, &tabs, current, !panel.is_empty());
                if let Some(view) = downloads_popup.as_ref() { raise(view); }
                if proton_popup_active.load(std::sync::atomic::Ordering::SeqCst) {
                    if let Some(view) = proton_popup.as_ref() { raise(view); }
                }
                return;
            }
            // F11 con el foco fuera de cualquier WebView2.
            Event::WindowEvent { event: WindowEvent::KeyboardInput { event: key, .. }, .. } => {
                if key.physical_key == KeyCode::F11 && key.state == ElementState::Pressed && !key.repeat {
                    let _ = native_proxy.send_event(Msg::F11);
                }
                return;
            }
            Event::UserEvent(message) => match message {
                Msg::Native => { windows.pump(target, &window, &native_proxy); return; }
                Msg::PopupChanged(id) => { windows.changed(id); return; }
                Msg::PopupClose(id) => { windows.close(id, &window); return; }
                Msg::DialogDone(ok, text) => { windows.dialog_done(ok, text, &window, &native_proxy); return; }
                Msg::F11 => {
                    if let Some(maximized) = fullscreen.take() {
                        window.set_fullscreen(None);
                        if maximized { window.set_maximized(true); }
                    } else {
                        fullscreen = Some(window.is_maximized());
                        // Sin bordes: no cambia la resolución del monitor.
                        window.set_fullscreen(Some(Fullscreen::Borderless(None)));
                        if panel != "wa" { panel.clear(); }
                    }
                }
                Msg::ExitFullscreen => {
                    if let Some(maximized) = fullscreen.take() {
                        window.set_fullscreen(None);
                        if maximized { window.set_maximized(true); }
                    }
                }
                Msg::Escape(id) => {
                    // Solo sale si la página no está usando Escape (campo, diálogo o vídeo).
                    if fullscreen.is_some() {
                        if let Some(view) = tabs.iter().find(|tab| tab.id == id).and_then(|tab| tab.view.as_ref()) {
                            let proxy = native_proxy.clone();
                            let _ = view.evaluate_script_with_callback("(()=>{const e=document.activeElement;return!!(document.fullscreenElement||e&&(e.isContentEditable||/^(INPUT|TEXTAREA|SELECT|IFRAME)$/.test(e.tagName))||document.querySelector('dialog[open],[aria-modal=true]'))})()", move |busy| {
                                if busy == "false" { let _ = proxy.send_event(Msg::ExitFullscreen); }
                            });
                        }
                    }
                    return;
                }
                Msg::Url(id, url) => {
                    loading.insert(id);
                    if let Some(tab) = tabs.iter_mut().find(|tab| tab.id == id) {
                        if tab.url != url {
                            tab.favicon_uri = None;
                        }
                        tab.url = url;
                    }
                }
                Msg::ChooseDownload(id) => {
                    let pending = pending_download_saves
                        .try_borrow_mut()
                        .ok()
                        .and_then(|mut items| items.remove(&id));
                    if let Some(pending) = pending {
                        #[cfg(target_os = "windows")]
                        {
                            let selected = choose_download_path(window.hwnd(), &pending.suggested_path);
                            let mut accepted = false;
                            if let Some(path) = selected {
                                use std::os::windows::ffi::OsStrExt;
                                let path_wide: Vec<u16> =
                                    path.as_os_str().encode_wide().chain([0]).collect();
                                let path_pointer = PCWSTR(path_wide.as_ptr());
                                let path_set = unsafe {
                                    pending.args.SetResultFilePath(path_pointer)
                                }
                                .is_ok();
                                let handled_set =
                                    unsafe { pending.args.SetHandled(true) }.is_ok();
                                let configured = path_set && handled_set;
                                let stored = configured
                                    && downloads
                                        .try_borrow_mut()
                                        .map(|mut store| store.set_destination(id, &path))
                                        .unwrap_or(false);
                                accepted = configured && stored;
                                if accepted {
                                    let name = path
                                        .file_name()
                                        .map(|value| value.to_string_lossy().to_string())
                                        .unwrap_or_else(|| "archivo".into());
                                    let _ = native_proxy.send_event(Msg::DownloadToast(
                                        format!("Descarga iniciada: {name}"),
                                        false,
                                    ));
                                    let _ = native_proxy.send_event(Msg::DownloadsChanged);
                                }
                            }
                            if !accepted {
                                let _ = unsafe { pending.args.SetCancel(true) };
                                let _ = native_proxy.send_event(Msg::DownloadsChanged);
                            }
                            let _ = unsafe { pending.deferral.Complete() };
                        }
                        #[cfg(not(target_os = "windows"))]
                        {
                            let _ = unsafe { pending.args.SetCancel(true) };
                            let _ = unsafe { pending.deferral.Complete() };
                        }
                    }
                }
                Msg::DownloadStarted(id) => {
                    loading.remove(&id);
                    if let Some(tab) = tabs.iter_mut().find(|tab|tab.id==id) {
                        if let Some(url)=committed_urls.get(&id) { tab.url=url.clone(); }
                    }
                }
                Msg::SourceUrl(id, source) => {
                    let url=if source=="about:blank"||source.starts_with("data:text/html") { NEW_TAB_URL.to_string() } else { source };
                    if let Some(tab) = tabs.iter_mut().find(|tab| tab.id == id) {
                        if tab.url != url {
                            tab.favicon_uri = None;
                            tab.url = url.clone();
                            committed_urls.insert(id,url.clone());
                            if let Ok(mut data) = browser_data.try_borrow_mut() { data.visit(&url, &tab.title); }
                        } else { committed_urls.insert(id,url.clone()); }
                    }
                }
                Msg::Title(id, title) => {
                    if let Some(tab) = tabs.iter_mut().find(|tab| tab.id == id) {
                        tab.title = if title.trim().is_empty() { "Nueva pestaña".into() } else { title };
                        if let Ok(mut data) = browser_data.try_borrow_mut() { data.update_history_title(&tab.url, &tab.title); }
                    }
                }
                Msg::Loaded(id, url) => {
                    loading.remove(&id);
                    if url != "about:blank" && !url.starts_with("data:text/html") {
                        committed_urls.insert(id,url.clone());
                        if let Some(tab) = tabs.iter().find(|tab| tab.id == id) {
                            if let Ok(mut data) = browser_data.try_borrow_mut() { data.visit(&url, &tab.title); }
                            if let Some(view) = &tab.view {
                                if let Ok(shield) = state.try_borrow() {
                                    if let Some(script) = shield.cosmetic_script(&url) {
                                        let _ = view.evaluate_script(&script);
                                        if url.contains("youtube.com/") { let _ = view.evaluate_script(YT_SKIP); }
                                    }
                                }
                            }
                        }
                    }
                }
                Msg::Open(url) => {
                    let id = next_id;
                    next_id = next_id.saturating_add(1);
                    tabs.push(Tab { id, url, title: "Nueva pestaña".into(), favicon_uri: None, pinned:false, audio_playing:false, muted:false, view: None, used: 0 });
                    current = tabs.len() - 1;
                    panel.clear();
                    update_bounds(&window, &bar, &tabs, current, false);
                }
                Msg::ProcessFailed(id) => {
                    loading.remove(&id);
                    if tabs.get(current).is_some_and(|tab|tab.id==id){let _=bar.evaluate_script("window.showProcessFailure?.()");}
                }
                Msg::FindCount(id,active,total) => {
                    if tabs.get(current).is_some_and(|tab|tab.id==id) {
                        let script=format!("window.updateFindCount?.({}, {})",active,total);
                        let _=bar.evaluate_script(&script);
                    }
                }
                Msg::AudioState(id,playing) => {
                    if let Some(tab)=tabs.iter_mut().find(|tab|tab.id==id){tab.audio_playing=playing;}
                    count_refresh_pending=true;
                }
                Msg::FaviconChanged(id, favicon_uri) => {
                    if let Some(tab) = tabs.iter_mut().find(|tab| tab.id == id) {
                        tab.favicon_uri = favicon_uri;
                    }
                }
                Msg::FiltersUpdated => {
                    if let Ok(mut current)=state.try_borrow_mut(){*current=shield::Shield::load(&data_dir);}
                    let _=bar.evaluate_script("window.showToast?.('Listas de protección actualizadas','success')");
                }
                Msg::CosmeticProbe(id,payload) => {
                    let now=Instant::now();
                    let allowed=cosmetic_probe_at.get(&id).is_none_or(|last|now.duration_since(*last)>=Duration::from_millis(100));
                    if !allowed { return; }
                    cosmetic_probe_at.insert(id,now);
                    if let Some(tab)=tabs.iter().find(|tab|tab.id==id) {
                        if let (Some(view),Ok(shield))=(tab.view.as_ref(),state.try_borrow()) {
                            if let Some(script)=shield.dynamic_cosmetic_script(&tab.url,&payload){let _=view.evaluate_script(&script);}
                        }
                    }
                }
                Msg::PermissionResult(payload) => {
                    let _ = bar.evaluate_script(&format!("window.permissionResult({payload})"));
                    return;
                }
                Msg::DownloadStateChanged(id, status, path, received, total, can_resume) => {
                    let display_name = path.as_ref().and_then(|value| value.file_name()).map(|value| value.to_string_lossy().to_string())
                        .or_else(|| downloads.borrow().path_for(id).and_then(|value| value.file_name().map(|name| name.to_string_lossy().to_string())))
                        .unwrap_or_else(|| "archivo".into());
                    downloads.borrow_mut().apply_state(id, &status, path, received, total, can_resume);
                    if fullscreen.is_some() && status != "En curso" && status != "Pausada" {
                        let failed = status == "Fallida" || status == "Interrumpida";
                        let message = match status.as_str() {
                            "Completada" => format!("Descarga completada: {display_name}"),
                            "Cancelada" => format!("Descarga cancelada: {display_name}"),
                            _ => format!("Descarga interrumpida: {display_name}"),
                        };
                        if let Some(view) = tabs.get(current).and_then(|tab| tab.view.as_ref()) {
                            let _ = view.evaluate_script(&download_toast_script(&message, failed));
                        }
                    }
                    download_refresh_pending = false;
                    last_download_refresh = Instant::now();
                }
                Msg::DownloadProgress(id, received, total) => {
                    downloads.borrow_mut().update_progress(id, received, total);
                    let next_refresh = last_download_refresh + Duration::from_millis(250);
                    if Instant::now() < next_refresh {
                        download_refresh_pending = true;
                        *control_flow = ControlFlow::WaitUntil(next_refresh);
                        return;
                    }
                    download_refresh_pending = false;
                    last_download_refresh = Instant::now();
                }
                Msg::DownloadToast(message, failed) => {
                    if fullscreen.is_some() {
                        if let Some(view) = tabs.get(current).and_then(|tab| tab.view.as_ref()) {
                            let _ = view.evaluate_script(&download_toast_script(&message, failed));
                        }
                    }
                    return;
                }
                Msg::DownloadsChanged => {
                    let next_refresh = last_download_refresh + Duration::from_millis(250);
                    if Instant::now() < next_refresh {
                        download_refresh_pending = true;
                        *control_flow = ControlFlow::WaitUntil(next_refresh);
                        return;
                    }
                    download_refresh_pending = false;
                    last_download_refresh = Instant::now();
                }
                Msg::Count => {
                    // Los contadores se actualizan internamente en cada bloqueo,
                    // pero la interfaz sólo se repinta como máximo cuatro veces
                    // por segundo y únicamente cuando el panel está abierto.
                    if panel != "shield" {
                        return;
                    }
                    let next_refresh = last_shield_refresh + Duration::from_millis(250);
                    if Instant::now() < next_refresh {
                        count_refresh_pending = true;
                        *control_flow = ControlFlow::WaitUntil(next_refresh);
                        return;
                    }
                    count_refresh_pending = false;
                    last_shield_refresh = Instant::now();
                }
                Msg::Wa(js) => { let _ = bar.evaluate_script(&js); return; }
                Msg::ProtonDismiss => {
                    if proton_popup_active.swap(false, std::sync::atomic::Ordering::SeqCst) {
                        if let Some(view) = proton_popup.as_ref() {
                            let _ = view.set_visible(false);
                        }
                        let _ = bar.evaluate_script("window.protonPopupClosed()");
                    }
                    return;
                }
                Msg::DownloadsPopupDismiss => {
                    if downloads_popup.take().is_some() {
                        downloads_popup_active.store(false, std::sync::atomic::Ordering::SeqCst);
                        let _ = bar.evaluate_script("window.downloadsPopupClosed()");
                    }
                    return;
                }
                Msg::DownloadsPopupReady => {}
                Msg::Ui(message) => {
                    let (command, argument) = message.split_once(' ').unwrap_or((&message, ""));
                    let mut layout_changed = false;
                    let current_url = tabs[current].url.clone();

                    match command {
                        "proton-open" | "proton-position" => {
                            let should_focus = command == "proton-open";
                            if should_focus {
                                proton_popup_active.store(true, std::sync::atomic::Ordering::SeqCst);
                            }
                            let bounds = proton_popup_bounds(&window, argument);
                            if proton_popup.is_none() {
                                // Comparte el entorno de la barra para mantener instalada y autenticada la extensión.
                                let popup_open_proxy = proton_popup_proxy.clone();
                                match WebViewBuilder::new()
                                    .with_environment(bar.environment())
                                    .with_browser_extensions_enabled(true)
                                    .with_bounds(bounds)
                                    .with_new_window_req_handler(move |url, _features| {
                                        let _ = popup_open_proxy.send_event(Msg::Open(url));
                                        wry::NewWindowResponse::Deny
                                    })
                                    .with_url(PROTON_POPUP_URL)
                                    .build_as_child(&window)
                                {
                                    Ok(view) => {
                                        let key_proxy = proton_popup_proxy.clone();
                                        unsafe {
                                            let controller = view.controller();
                                            let mut key_token = Default::default();
                                            let key_handler = AcceleratorKeyPressedEventHandler::create(Box::new(move |_, args| {
                                                let Some(args) = args else { return Ok(()) };
                                                let mut kind = COREWEBVIEW2_KEY_EVENT_KIND::default();
                                                let mut key = 0u32;
                                                args.KeyEventKind(&mut kind)?;
                                                args.VirtualKey(&mut key)?;
                                                if kind == COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN && key == 0x1B {
                                                    args.SetHandled(true)?;
                                                    let _ = key_proxy.send_event(Msg::ProtonDismiss);
                                                }
                                                Ok(())
                                            }));
                                            let _ = controller.add_AcceleratorKeyPressed(&key_handler, &mut key_token);
                                        }
                                        proton_popup = Some(view);
                                    }
                                    Err(error) => {
                                        proton_popup_active.store(false, std::sync::atomic::Ordering::SeqCst);
                                        let message = serde_json::to_string(&format!("No se pudo abrir Proton VPN: {error}"))
                                            .unwrap_or_else(|_| "\"No se pudo abrir Proton VPN\"".into());
                                        let _ = bar.evaluate_script(&format!("window.protonPopupError({message})"));
                                    }
                                }
                            }
                            if let Some(view) = proton_popup.as_ref() {
                                let _ = view.set_bounds(bounds);
                                if should_focus {
                                    let _ = view.set_visible(true);
                                    let _ = view.focus();
                                    raise(view);
                                } else if proton_popup_active.load(std::sync::atomic::Ordering::SeqCst) {
                                    raise(view);
                                }
                            }
                        }
                        "proton-close" => {
                            proton_popup_active.store(false, std::sync::atomic::Ordering::SeqCst);
                            if let Some(view) = proton_popup.as_ref() {
                                let _ = view.set_visible(false);
                            }
                        }
                        "downloads-popup-open" => {
                            downloads_popup_active.store(true, std::sync::atomic::Ordering::SeqCst);
                            let bounds = downloads_popup_bounds(&window, argument);
                            if let Some(view) = downloads_popup.as_ref() {
                                let _ = view.set_bounds(bounds);
                                let _ = view.set_visible(true);
                                let _ = view.focus();
                                raise(view);
                            } else {
                                let popup_html = {
                                    let prefs = preferences.borrow();
                                    let entries = downloads.borrow().snapshot();
                                    build_downloads_popup_html(&prefs.theme, &prefs.accent, &entries)
                                };
                                let popup_ipc_proxy = downloads_popup_proxy.clone();
                                let popup_ready_proxy = downloads_popup_proxy.clone();
                                match WebViewBuilder::new()
                                    .with_environment(bar.environment())
                                    .with_browser_extensions_enabled(true)
                                    .with_bounds(bounds)
                                    .with_html(popup_html)
                                    .with_on_page_load_handler(move |event, _url| {
                                        if matches!(event, PageLoadEvent::Finished) {
                                            let _ = popup_ready_proxy.send_event(Msg::DownloadsPopupReady);
                                        }
                                    })
                                    .with_ipc_handler(move |request| {
                                        let _ = popup_ipc_proxy.send_event(Msg::Ui(request.into_body()));
                                    })
                                    .build_as_child(&window)
                                {
                                    Ok(view) => {
                                        let key_proxy = downloads_popup_proxy.clone();
                                        unsafe {
                                            let controller = view.controller();
                                            let mut key_token = Default::default();
                                            let key_handler = AcceleratorKeyPressedEventHandler::create(Box::new(move |_, args| {
                                                let Some(args) = args else { return Ok(()) };
                                                let mut kind = COREWEBVIEW2_KEY_EVENT_KIND::default();
                                                let mut key = 0u32;
                                                args.KeyEventKind(&mut kind)?;
                                                args.VirtualKey(&mut key)?;
                                                if kind == COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN && key == 0x1B {
                                                    args.SetHandled(true)?;
                                                    let _ = key_proxy.send_event(Msg::DownloadsPopupDismiss);
                                                }
                                                Ok(())
                                            }));
                                            let _ = controller.add_AcceleratorKeyPressed(&key_handler, &mut key_token);
                                        }
                                        downloads_popup = Some(view);
                                        if let Some(view) = downloads_popup.as_ref() {
                                            let _ = view.set_visible(true);
                                            let _ = view.focus();
                                            raise(view);
                                        }
                                    }
                                    Err(error) => {
                                        downloads_popup_active.store(false, std::sync::atomic::Ordering::SeqCst);
                                        let message = serde_json::to_string(&format!("No se pudo abrir el panel de descargas: {error}"))
                                            .unwrap_or_else(|_| "\"No se pudo abrir el panel de descargas\"".into());
                                        let _ = bar.evaluate_script(&format!("window.downloadsPopupError({message})"));
                                    }
                                }
                            }
                            return;
                        }
                        "downloads-popup-position" => {
                            if let Some(view) = downloads_popup.as_ref() {
                                let _ = view.set_bounds(downloads_popup_bounds(&window, argument));
                                let _ = view.set_visible(true);
                                raise(view);
                            }
                            return;
                        }
                        "downloads-popup-close" => {
                            downloads_popup.take();
                            downloads_popup_active.store(false, std::sync::atomic::Ordering::SeqCst);
                            let _ = bar.evaluate_script("window.downloadsPopupClosed()");
                            return;
                        }
                        "downloads-popup-manager" => {
                            downloads_popup.take();
                            downloads_popup_active.store(false, std::sync::atomic::Ordering::SeqCst);
                            let _ = bar.evaluate_script("window.downloadsPopupClosed()");
                            panel = "downloads".into();
                            layout_changed = true;
                        }
                        "exitfs" => { let _ = native_proxy.send_event(Msg::ExitFullscreen); }
                        "suggest" => {
                            let request = serde_json::from_str::<serde_json::Value>(argument).unwrap_or(serde_json::Value::Null);
                            let request_id = request.get("id").and_then(serde_json::Value::as_u64).unwrap_or(0);
                            let query = request.get("query").and_then(serde_json::Value::as_str).unwrap_or("");
                            let list = browser_data.try_borrow()
                                .map(|data| data.suggestions_json(query))
                                .unwrap_or_default();
                            let payload = serde_json::to_string(&list).unwrap_or_else(|_| "[]".into());
                            let script = format!("setSuggest({request_id},{payload})");
                            let _ = bar.evaluate_script(&script);
                            // Las sugerencias no necesitan provocar un render general del navegador.
                            return;
                        }
                        "tab-move" => {
                            let mut parts = argument.split_whitespace();
                            let from_id = parts.next().and_then(|value| value.parse::<u32>().ok());
                            let target_id = parts.next().and_then(|value| value.parse::<u32>().ok());
                            let after = parts.next() == Some("after");
                            if let (Some(from_id), Some(target_id)) = (from_id, target_id) {
                                let _ = reorder_tabs(&mut tabs, &mut current, from_id, target_id, after);
                            }
                        }
                        "go" => {
                            if let Some(view) = tabs[current].view.as_ref() {
                                let target = to_url(argument, &preferences.borrow());
                                let _ = view.load_url(&target);
                            }
                        }
                        "search" => {
                            let query = argument.trim();
                            if !query.is_empty() {
                                if let Some(view) = tabs[current].view.as_ref() {
                                    let target = search_url(&preferences.borrow().search, query);
                                    let _ = view.load_url(&target);
                                }
                            }
                        }
                        "back" => {
                            if let Some(view) = tabs[current].view.as_ref() {
                                let _ = unsafe { view.webview().GoBack() };
                            }
                        }
                        "fwd" => {
                            if let Some(view) = tabs[current].view.as_ref() {
                                let _ = unsafe { view.webview().GoForward() };
                            }
                        }
                        "reload" => {
                            if let Some(view) = tabs[current].view.as_ref() {
                                let _ = view.reload();
                            }
                        }
                        "stop" => {
                            if let Some(view) = tabs[current].view.as_ref() {
                                let _ = unsafe { view.webview().Stop() };
                            }
                        }
                        "home" => {
                            let html = build_new_tab_html(&preferences.borrow());
                            if let Some(view) = tabs[current].view.as_ref() {
                                let _ = view.load_html(&html);
                            }
                            tabs[current].url = NEW_TAB_URL.to_string();
                            tabs[current].title = "Nueva pestaña".into();
                            panel.clear();
                            layout_changed = true;
                        }
                        "find" => {
                            find_query=argument.to_string();
                            if !find_query.is_empty() {
                                let id=tabs[current].id;
                                if let Some((old,tokens1,tokens2))=find_sessions.remove(&id){stop_find_session(&old,(tokens1,tokens2));}
                                if let Some(view)=tabs[current].view.as_ref() {
                                    if let Some(session)=start_native_find(view,id,&find_query,ui_proxy.clone()) {
                                        find_sessions.insert(id,session);
                                    } else if let Ok(query)=serde_json::to_string(&find_query) {
                                        let script=format!("window.find({query}, false, false, true, false, true, false);");
                                        let _=view.evaluate_script(&script);
                                    }
                                }
                            }
                        }
                        "find-next" | "find-prev" => {
                            if !find_query.is_empty() {
                                let id=tabs[current].id;
                                if let Some((find,_,_))=find_sessions.get(&id) {
                                    unsafe{let _=if command=="find-prev"{find.FindPrevious()}else{find.FindNext()};}
                                } else if let (Some(view),Ok(query))=(tabs[current].view.as_ref(),serde_json::to_string(&find_query)) {
                                    let backwards=if command=="find-prev"{"true"}else{"false"};
                                    let script=format!("window.find({query}, false, {backwards}, true, false, true, false);");
                                    let _=view.evaluate_script(&script);
                                }
                            }
                        }
                        "find-clear" => {
                            let id=tabs[current].id;
                            if let Some((find,count_token,index_token))=find_sessions.remove(&id) {
                                stop_find_session(&find,(count_token,index_token));
                            } else if let Some(view)=tabs[current].view.as_ref() {
                                let _=view.evaluate_script("window.getSelection()?.removeAllRanges();");
                            }
                            let _=bar.evaluate_script("window.updateFindCount?.(0,0)");
                            find_query.clear();
                        }
                        "panel-page-dismiss" => {
                            if panel == "shield" {
                                panel.clear();
                                layout_changed = true;
                            }
                        }
                        "panel" => {
                            let requested = argument.trim();
                            // Abrir el gestor completo sustituye al desplegable rápido.
                            if requested == "downloads" {
                                downloads_popup.take();
                                downloads_popup_active.store(false, std::sync::atomic::Ordering::SeqCst);
                                let _ = bar.evaluate_script("window.downloadsPopupClosed()");
                            }
                            // El desplegable rápido ya no forma parte del panel de la barra.
                            if requested != "downloads-quick" {
                                panel = if panel == requested || requested.is_empty() { String::new() } else { requested.to_string() };
                                layout_changed = true;
                            }
                        }
                        "bookmark-add" => {
                            if let Ok(mut data) = browser_data.try_borrow_mut() {
                                data.add_bookmark(&current_url, &tabs[current].title);
                            }
                            panel = "bookmarks".into();
                            layout_changed = true;
                        }
                        "bookmark-remove" => {
                            if let Ok(index) = argument.parse::<usize>() {
                                if let Ok(mut data) = browser_data.try_borrow_mut() { data.remove_bookmark(index); }
                            }
                        }
                        "bookmark-edit" => {
                            if let Ok(value)=serde_json::from_str::<serde_json::Value>(argument) {
                                if let (Some(index),Some(title))=(value.get("index").and_then(|v|v.as_u64()),value.get("title").and_then(|v|v.as_str())) {
                                    if let Ok(mut data)=browser_data.try_borrow_mut(){data.update_bookmark(index as usize,title);}
                                }
                            }
                        }
                        "history-remove" => {
                            if let Ok(index)=argument.parse::<usize>() { if let Ok(mut data)=browser_data.try_borrow_mut(){data.remove_history(index);} }
                        }
                        "bookmark-import" => {
                            if argument.len()<=400_000 {
                                if let Ok(items)=serde_json::from_str::<Vec<serde_json::Value>>(argument) {
                                    let imported=browser_data.try_borrow_mut().map(|mut data|data.import_bookmarks(&items)).unwrap_or(0);
                                    let script=format!("window.showToast?.('Se importaron {} marcadores','success')",imported);
                                    let _=bar.evaluate_script(&script);
                                }
                            }
                        }
                        "bookmark-open" | "history-open" => {
                            if let Ok(index) = argument.parse::<usize>() {
                                let target = if command == "bookmark-open" {
                                    browser_data.borrow().bookmarks.get(index).map(|item| item.url.clone())
                                } else {
                                    browser_data.borrow().history.get(index).map(|item| item.url.clone())
                                };
                                if let (Some(url), Some(view)) = (target, tabs[current].view.as_ref()) { let _ = view.load_url(&url); }
                                panel.clear();
                                layout_changed = true;
                            }
                        }
                        "history-clear" => {
                            if let Ok(mut data) = browser_data.try_borrow_mut() { data.clear_history(); }
                        }
                        "clear-selected" => {
                            if let Ok(options)=serde_json::from_str::<serde_json::Value>(argument) {
                                let clear_history=options.get("history").and_then(|v|v.as_bool()).unwrap_or(false);
                                let clear_cookies=options.get("cookies").and_then(|v|v.as_bool()).unwrap_or(false);
                                let clear_cache=options.get("cache").and_then(|v|v.as_bool()).unwrap_or(false);
                                let clear_downloads=options.get("downloads").and_then(|v|v.as_bool()).unwrap_or(false);
                                let mut kinds=COREWEBVIEW2_BROWSING_DATA_KINDS::default();
                                if clear_history { kinds|=COREWEBVIEW2_BROWSING_DATA_KINDS_BROWSING_HISTORY; }
                                if clear_cookies { kinds|=COREWEBVIEW2_BROWSING_DATA_KINDS_COOKIES; }
                                if clear_cache { kinds|=COREWEBVIEW2_BROWSING_DATA_KINDS_DISK_CACHE|COREWEBVIEW2_BROWSING_DATA_KINDS_CACHE_STORAGE; }
                                if kinds.0!=0 {
                                    if let Some(view)=tabs[current].view.as_ref() {
                                        if clear_selected_webview_data(view,kinds).is_err() {
                                            let _=bar.evaluate_script("window.showToast?.('No se pudieron borrar todos los datos del sitio','error')");
                                        }
                                    }
                                }
                                if clear_history { if let Ok(mut data)=browser_data.try_borrow_mut(){data.clear_history();} }
                                if clear_downloads { if let Ok(mut store)=downloads.try_borrow_mut(){store.clear_finished();} let _=ui_proxy.send_event(Msg::DownloadsChanged); }
                                let _=bar.evaluate_script("window.showToast?.('Datos seleccionados eliminados','success')");
                            }
                        }
                        "clear-data" => {
                            let kinds=COREWEBVIEW2_BROWSING_DATA_KINDS_COOKIES|COREWEBVIEW2_BROWSING_DATA_KINDS_DISK_CACHE|COREWEBVIEW2_BROWSING_DATA_KINDS_CACHE_STORAGE|COREWEBVIEW2_BROWSING_DATA_KINDS_BROWSING_HISTORY;
                            if let Some(view)=tabs[current].view.as_ref(){let _=clear_selected_webview_data(view,kinds);}
                            if let Ok(mut data)=browser_data.try_borrow_mut(){data.clear_history();}
                        }
                        "download-folder" => {
                            let dir = downloads.borrow().downloads_dir.clone();
                            open_downloads_folder(&dir);
                        }
                        "download-reveal" | "download-open" => {
                            if let Ok(id) = argument.parse::<u64>() {
                                if let Some(path) = downloads.borrow().path_for(id) {
                                    if command == "download-reveal" { reveal_download(&path); }
                                    else if path.exists() && confirm_open_download(&path) { let _ = Command::new("explorer.exe").arg(&path).spawn(); }
                                }
                            }
                        }
                        "download-pause" | "download-resume" | "download-cancel" => {
                            if let Ok(id) = argument.parse::<u64>() {
                                if let Ok(mut store) = downloads.try_borrow_mut() {
                                    match command {
                                        "download-pause" => { store.pause(id); }
                                        "download-resume" => { store.resume(id); }
                                        "download-cancel" => { store.cancel(id); }
                                        _ => {}
                                    }
                                }
                            }
                        }
                        "download-clear" => {
                            if let Ok(mut store) = downloads.try_borrow_mut() { store.clear_finished(); }
                        }
                        "permission-internal" => {
                            let mut parts = argument.split_whitespace();
                            let permission = parts.next().unwrap_or("");
                            let decision = parts.next().unwrap_or("");
                            // WhatsApp y las funciones integradas se ejecutan desde fortune://localhost.
                            if let Err(error) = set_site_permission(&bar, "http://fortune.localhost", permission, decision, "app", permission_proxy.clone()) {
                                let payload = serde_json::json!({"kind": permission, "scope": "app", "ok": false, "error": error}).to_string();
                                let _ = bar.evaluate_script(&format!("window.permissionResult({payload})"));
                            }
                        }
                        "permission" => {
                            let mut parts = argument.split_whitespace();
                            let permission = parts.next().unwrap_or("");
                            let decision = parts.next().unwrap_or("");
                            let origin = Url::parse(&current_url).ok()
                                .filter(|url| matches!(url.scheme(), "http" | "https"))
                                .map(|url| url.origin().ascii_serialization());
                            let Some(origin) = origin else {
                                let payload = serde_json::json!({"kind": permission, "scope": "site", "ok": false, "error": "Abre una página HTTP o HTTPS para modificar sus permisos."}).to_string();
                                let _ = bar.evaluate_script(&format!("window.permissionResult({payload})"));
                                return;
                            };
                            let Some(view) = tabs[current].view.as_ref() else {
                                let payload = serde_json::json!({"kind": permission, "scope": "site", "ok": false, "error": "No hay una página activa."}).to_string();
                                let _ = bar.evaluate_script(&format!("window.permissionResult({payload})"));
                                return;
                            };
                            if let Err(error) = set_site_permission(view, &origin, permission, decision, "site", permission_proxy.clone()) {
                                let payload = serde_json::json!({"kind": permission, "scope": "site", "ok": false, "error": error}).to_string();
                                let _ = bar.evaluate_script(&format!("window.permissionResult({payload})"));
                            }
                        }
                        "print" => {
                            if let Some(view) = tabs[current].view.as_ref() { let _ = view.print(); }
                        }
                        "shield-toggle" => {
                            if let Ok(mut shield) = state.try_borrow_mut() {
                                shield.toggle_enabled();
                            }
                            if let Some(view) = tabs[current].view.as_ref() {
                                let _ = view.reload();
                            }
                        }
                        "site-toggle" => {
                            if let Ok(mut shield) = state.try_borrow_mut() {
                                shield.toggle_site_exception(&current_url);
                            }
                            if let Some(view) = tabs[current].view.as_ref() {
                                let _ = view.reload();
                            }
                        }
                        "new" => {
                            let id=next_id;next_id=next_id.saturating_add(1);let home=search_home(&preferences.borrow().search).to_string();
                            tabs.push(Tab{id,url:home,title:"Nueva pestaña".into(),favicon_uri:None,pinned:false,audio_playing:false,muted:false,view:None,used:0});current=tabs.len()-1;panel.clear();layout_changed=true;
                        }
                        "reopen" => {
                            if let Some((url,title))=closed_tabs.pop(){let id=next_id;next_id=next_id.saturating_add(1);tabs.push(Tab{id,url,title,favicon_uri:None,pinned:false,audio_playing:false,muted:false,view:None,used:0});current=tabs.len()-1;panel.clear();layout_changed=true;}
                        }
                        "tab-duplicate" => {
                            if let Ok(source_id)=argument.parse::<u32>() {
                                if let Some(source)=tabs.iter().find(|tab|tab.id==source_id) {
                                    let url=source.url.clone();let title=source.title.clone();
                                    let id=next_id;next_id=next_id.saturating_add(1);
                                    tabs.push(Tab{id,url,title,favicon_uri:None,pinned:false,audio_playing:false,muted:false,view:None,used:0});
                                    current=tabs.len()-1;panel.clear();layout_changed=true;
                                }
                            }
                        }
                        "tab-mute" => {
                            if let Ok(id)=argument.parse::<u32>() {
                                if let Some(tab)=tabs.iter_mut().find(|tab|tab.id==id) {
                                    let next=!tab.muted;
                                    if let Some(view)=tab.view.as_ref() {
                                        if let Ok(core)=view.webview().cast::<ICoreWebView2_8>() {
                                            if unsafe{core.SetIsMuted(next)}.is_ok(){tab.muted=next;}
                                        }
                                    } else {tab.muted=next;}
                                    panel.clear();layout_changed=true;
                                }
                            }
                        }
                        "tab-pin" => {
                            if let Ok(id)=argument.parse::<u32>() {
                                if let Some(index)=tabs.iter().position(|tab|tab.id==id) {
                                    let active_id=tabs.get(current).map(|tab|tab.id);
                                    let mut moved=tabs.remove(index);
                                    moved.pinned = !moved.pinned;
                                    let insert_at=if moved.pinned {
                                        tabs.iter().position(|tab|!tab.pinned).unwrap_or(tabs.len())
                                    } else {
                                        tabs.iter().rposition(|tab|tab.pinned).map_or(0,|index|index+1)
                                    };
                                    tabs.insert(insert_at,moved);
                                    current=active_id.and_then(|active|tabs.iter().position(|tab|tab.id==active)).unwrap_or(0);
                                    panel.clear();layout_changed=true;
                                }
                            }
                        }
                        "tab-close-others" => {
                            if let Ok(keep_id)=argument.parse::<u32>() {
                                if tabs.iter().any(|tab|tab.id==keep_id) {
                                    for index in (0..tabs.len()).rev() {
                                        if tabs[index].id==keep_id {continue}
                                        let mut removed=tabs.remove(index);
                                        let id=removed.id;
                                        if let Ok(mut shield)=state.try_borrow_mut(){shield.remove_page(id);}
                                        cosmetic_probe_at.remove(&id);committed_urls.remove(&id);
                                        if let Some((find,a,b))=find_sessions.remove(&id){stop_find_session(&find,(a,b));}
                                        closed_tabs.push((removed.url.clone(),removed.title.clone()));
                                        if downloads.borrow().has_active_for_tab(id) {
                                            if let Some(view)=removed.view.take(){mute_and_pause_media(&view);let _=view.set_visible(false);detached_download_tabs.push((id,view));}
                                        }
                                    }
                                    if closed_tabs.len()>32{let excess=closed_tabs.len()-32;closed_tabs.drain(0..excess);}
                                    current=tabs.iter().position(|tab|tab.id==keep_id).unwrap_or(0);
                                    panel.clear();layout_changed=true;
                                }
                            }
                        }
                        "focus-address" => {let _=bar.evaluate_script("(()=>{const input=document.getElementById('address');input?.focus();input?.select()})()");return;}
                        "tab-next" => {if !tabs.is_empty(){current=(current+1)%tabs.len();panel.clear();layout_changed=true;}}
                        "tab-prev" => {if !tabs.is_empty(){current=(current+tabs.len()-1)%tabs.len();panel.clear();layout_changed=true;}}
                        "tab-index" => {if let Ok(i)=argument.parse::<usize>(){if (1..=tabs.len()).contains(&i){current=i-1;panel.clear();layout_changed=true;}}}
                        "download-retry" => {if let Ok(id)=argument.parse::<u64>(){if let Some(url)=downloads.borrow().url_for(id){if let Some(view)=tabs[current].view.as_ref(){let _=view.load_url(&url);}panel.clear();layout_changed=true;}}}
                        "tab" => {
                            if let Ok(index) = argument.parse::<usize>() {
                                if index < tabs.len() {
                                    current = index;
                                }
                            }
                        }
                        "close" if tabs.len() > 1 => {
                            let id = argument.parse::<u32>().unwrap_or(tabs[current].id);
                            if let Some(index) = tabs.iter().position(|tab| tab.id == id) {
                                if let Ok(mut shield) = state.try_borrow_mut() {
                                    shield.remove_page(id);
                                }
                                cosmetic_probe_at.remove(&id);
                                committed_urls.remove(&id);
                                if let Some((find,count_token,index_token))=find_sessions.remove(&id){stop_find_session(&find,(count_token,index_token));}
                                let removed_tab = tabs.remove(index);
                                closed_tabs.push((removed_tab.url.clone(),removed_tab.title.clone()));
                                if closed_tabs.len()>32{closed_tabs.remove(0);}
                                if downloads.borrow().has_active_for_tab(id) {
                                    if let Some(view) = removed_tab.view {
                                        // Silencia audio global y pausa los elementos multimedia HTML5,
                                        // sin detener la navegación ni suspender el renderer.
                                        mute_and_pause_media(&view);
                                        let _ = view.set_visible(false);
                                        detached_download_tabs.push((id, view));
                                    }
                                }
                                if index < current {
                                    current -= 1;
                                } else if index == current {
                                    current = current.min(tabs.len() - 1);
                                }
                            }
                        }
                        "wallpaper-reset" => {
                            let mut prefs = preferences.borrow_mut();
                            prefs.wallpaper_data_url = None;
                            prefs.save(&data_dir);
                            let html = build_new_tab_html(&prefs);
                            for tab in tabs.iter().filter(|tab| tab.url == NEW_TAB_URL) {
                                if let Some(view) = tab.view.as_ref() { let _ = view.load_html(&html); }
                            }
                        }
                        "icon-reset" => {
                            let _ = fs::remove_file(data_dir.join("custom-icon.rgba"));
                            window.set_window_icon(default_window_icon());
                            #[cfg(target_os = "windows")]
                            window.set_taskbar_icon(default_window_icon());
                        }
                        "profile-save" | "profile-create" => {
                            let create_new = command == "profile-create";
                            let parsed = serde_json::from_str::<serde_json::Value>(argument);
                            match parsed {
                                Ok(value) => {
                                    let name = value.get("name").and_then(|v| v.as_str()).unwrap_or("").trim();
                                    let name = name.chars().take(40).collect::<String>();
                                    let avatar = value.get("avatar").and_then(|v| v.as_str()).unwrap_or("");
                                    let remove_avatar = value.get("removeAvatar").and_then(|v| v.as_bool()).unwrap_or(false);
                                    let avatar_bytes = if !avatar.is_empty() {
                                        match avatar.split_once(',') {
                                            Some((mime, encoded)) if mime == "data:image/webp;base64" && encoded.len() <= 900_000 => {
                                                match decode_base64(encoded) {
                                                    Some(bytes) if bytes.len() <= 640 * 1024 && bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") => Some(bytes),
                                                    Some(_) => None,
                                                    None => None,
                                                }
                                            }
                                            _ => None,
                                        }
                                    } else { None };
                                    let avatar_invalid = !avatar.is_empty() && avatar_bytes.is_none();
                                    let operation = if name.is_empty() {
                                        Err("Escribe un nombre para el perfil.".to_string())
                                    } else if avatar_invalid {
                                        Err("La fotografía debe convertirse a WebP y no superar 640 KB.".to_string())
                                    } else {
                                        let mut store = profiles.borrow_mut();
                                        let mut prefs = preferences.borrow_mut();
                                        if create_new || store.active_id.is_none() {
                                            store.create(&data_dir, name, avatar_bytes.as_deref(), &mut prefs)
                                        } else {
                                            store.update_active(&data_dir, name, avatar_bytes.as_deref(), remove_avatar, &mut prefs)
                                        }
                                    };
                                    match operation {
                                        Ok(()) => {
                                            let prefs = preferences.borrow();
                                            refresh_new_tabs(&tabs, &prefs);
                                            panel = "profile".into();
                                            layout_changed = true;
                                            let payload = serde_json::json!({"kind":"profile", "ok":true, "message":if create_new {"Perfil creado."} else {"Perfil guardado."}}).to_string();
                                            let _ = bar.evaluate_script(&format!("window.profileResult({payload})"));
                                        }
                                        Err(error) => {
                                            let payload = serde_json::json!({"kind":"profile", "ok":false, "error":error}).to_string();
                                            let _ = bar.evaluate_script(&format!("window.profileResult({payload})"));
                                        }
                                    }
                                }
                                Err(error) => {
                                    let payload = serde_json::json!({"kind":"profile", "ok":false, "error":error.to_string()}).to_string();
                                    let _ = bar.evaluate_script(&format!("window.profileResult({payload})"));
                                }
                            }
                        }
                        "profile-switch" => {
                            let mut store = profiles.borrow_mut();
                            let mut prefs = preferences.borrow_mut();
                            match store.switch(&data_dir, argument.trim(), &mut prefs) {
                                Ok(()) => {
                                    refresh_new_tabs(&tabs, &prefs);
                                    panel = "profile".into();
                                    layout_changed = true;
                                }
                                Err(error) => {
                                    let payload = serde_json::json!({"kind":"profile", "ok":false, "error":error}).to_string();
                                    let _ = bar.evaluate_script(&format!("window.profileResult({payload})"));
                                }
                            }
                        }
                        "profile-logout" => {
                            let mut store = profiles.borrow_mut();
                            let mut prefs = preferences.borrow_mut();
                            match store.logout(&data_dir, &mut prefs) {
                                Ok(()) => {
                                    refresh_new_tabs(&tabs, &prefs);
                                    panel = "profile".into();
                                    layout_changed = true;
                                }
                                Err(error) => {
                                    let payload = serde_json::json!({"kind":"profile", "ok":false, "error":error}).to_string();
                                    let _ = bar.evaluate_script(&format!("window.profileResult({payload})"));
                                }
                            }
                        }
                        "profile-skip" => {
                            if let Ok(mut prefs) = preferences.try_borrow_mut() {
                                prefs.profile_prompt_dismissed = true;
                                prefs.save(&data_dir);
                            }
                            panel.clear();
                            layout_changed = true;
                        }
                        "setting" => {
                            if let Some((key, value)) = argument.split_once(' ') {
                                match key {
                                    "restore_session" if value=="true"||value=="false"=>{
                                        let mut prefs=preferences.borrow_mut();prefs.restore_session=value=="true";prefs.save(&data_dir);
                                        if !prefs.restore_session{let _=fs::remove_file(data_dir.join("session.json"));}
                                    }
                                    "search" if ["google", "bing", "duckduckgo", "startpage", "ecosia", "brave"].contains(&value) => {
                                        let mut prefs = preferences.borrow_mut();
                                        prefs.search = value.to_string();
                                        prefs.save(&data_dir);
                                        let html = build_new_tab_html(&prefs);
                                        for tab in tabs.iter().filter(|tab| tab.url == NEW_TAB_URL) {
                                            if let Some(view) = tab.view.as_ref() { let _ = view.load_html(&html); }
                                        }
                                    }
                                    "theme" if THEMES.contains(&value) => {
                                        let mut prefs = preferences.borrow_mut();
                                        prefs.theme = value.to_string();
                                        // Elegir un tema vuelve a su color propio.
                                        prefs.accent.clear();
                                        prefs.save(&data_dir);
                                        refresh_new_tabs(&tabs, &prefs);
                                    }
                                    "accent" if value == "none" || is_color(value) => {
                                        let mut prefs = preferences.borrow_mut();
                                        prefs.accent = if value == "none" { String::new() } else { value.to_string() };
                                        prefs.save(&data_dir);
                                        refresh_new_tabs(&tabs, &prefs);
                                    }
                                    "wallpaper" if value.len() <= MAX_WALLPAPER_DATA_URL && is_allowed_wallpaper(value) => {
                                        let mut prefs = preferences.borrow_mut();
                                        prefs.wallpaper_data_url = Some(value.to_string());
                                        prefs.save(&data_dir);
                                        let html = build_new_tab_html(&prefs);
                                        for tab in tabs.iter().filter(|tab| tab.url == NEW_TAB_URL) {
                                            if let Some(view) = tab.view.as_ref() { let _ = view.load_html(&html); }
                                        }
                                    }
                                    "icon" => {
                                        if let Some(bytes) = decode_base64(value) {
                                            if bytes.len() == 64 * 64 * 4 {
                                                if let Ok(icon) = Icon::from_rgba(bytes.clone(), 64, 64) {
                                                    if fs::write(data_dir.join("custom-icon.rgba"), &bytes).is_ok() {
                                                        window.set_window_icon(Some(icon));
                                                        #[cfg(target_os = "windows")]
                                                        if let Ok(taskbar_icon) = Icon::from_rgba(bytes, 64, 64) {
                                                            window.set_taskbar_icon(Some(taskbar_icon));
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                    _ => {}
                                }
                            }
                        }
                        _ => {}
                    }

                    shield_panel_active.store(panel == "shield", std::sync::atomic::Ordering::SeqCst);
                    if layout_changed {
                        update_bounds(&window, &bar, &tabs, current, !panel.is_empty());
                    }
                }
            },
            _ => return,
        }

        // Cambio de pestaña: se suspende la anterior y se restaura o crea la nueva.
        let tab_changed = tabs[current].id != previous_id;
        if tab_changed && panel == "shield" {
            panel.clear();
            shield_panel_active.store(false, std::sync::atomic::Ordering::SeqCst);
        }
        if tab_changed && downloads_popup.take().is_some() {
            downloads_popup_active.store(false, std::sync::atomic::Ordering::SeqCst);
            let _ = bar.evaluate_script("window.downloadsPopupClosed()");
        }
        if tab_changed && proton_popup_active.swap(false, std::sync::atomic::Ordering::SeqCst) {
            if let Some(view) = proton_popup.as_ref() { let _ = view.set_visible(false); }
            let _ = bar.evaluate_script("window.protonPopupClosed()");
        }
        if tab_changed {
            clock = clock.saturating_add(1);
            if let Some(previous) = tabs.iter_mut().find(|tab| tab.id == previous_id) {
                previous.used = clock;
                if let Some(view) = &previous.view {
                    let _ = view.set_visible(false);
                    shield::suspend(&view.webview());
                }
            }
            let (_, body) = rects(&window, !panel.is_empty());
            let tab = &mut tabs[current];
            match &tab.view {
                Some(view) => {
                    let _ = view.set_bounds(body);
                    let _ = view.set_visible(true);
                    shield::resume(&view.webview());
                }
                None => {
                    tab.view = make_tab(&window, tab.id, &tab.url, body).ok();
                    if tab.muted { if let Some(view)=tab.view.as_ref(){if let Ok(core)=view.webview().cast::<ICoreWebView2_8>(){let _=unsafe{core.SetIsMuted(true)};}} }
                }
            }
        }

        windows.retain_tabs(|id| tabs.iter().any(|tab| tab.id == id));

        let wa_open = panel == "wa";
        let chrome_hidden = fullscreen.is_some() && (panel.is_empty() || wa_open);
        let full_changed = FULL.swap(chrome_hidden, std::sync::atomic::Ordering::Relaxed) != chrome_hidden;
        let wa_changed = WA.swap(wa_open, std::sync::atomic::Ordering::Relaxed) != wa_open;
        if wa_changed || full_changed || tab_changed {
            update_bounds(&window, &bar, &tabs, current, !panel.is_empty());
        }

        let preferences = preferences.borrow();
        let profiles_snapshot = profiles.borrow().list_json();
        let shield = state.borrow();
        let current_tab = &tabs[current];
        let downloads_snapshot = downloads.borrow().snapshot();
        let bookmarks_snapshot = if panel == "bookmarks" { BrowserData::records_json(&browser_data.borrow().bookmarks) } else { Vec::new() };
        let history_snapshot = if panel == "history" { BrowserData::records_json(&browser_data.borrow().history) } else { Vec::new() };
        let data = serde_json::json!({
            "tabs": tabs.iter().map(tab_record).collect::<Vec<_>>(),
            "current": current,
            "loading": &loading,
            "url": &current_tab.url,
            "panel": &panel,
            "fullscreen": chrome_hidden,
            "theme": &preferences.theme,
            "accent": &preferences.accent,
            "search": &preferences.search,
            "wallpaperSet": preferences.wallpaper_data_url.is_some(),
            "restoreSession": preferences.restore_session,
            "profileName": &preferences.profile_name,
            "profileAvatar": data_dir.join("profile-avatar.webp").exists(),
            "profiles": profiles_snapshot,
            "googleOAuthConfigured": option_env!("FORTUNE_GOOGLE_CLIENT_ID").is_some(),
            "customIcon": data_dir.join("custom-icon.rgba").exists(),
            "shield": shield.snapshot(current_tab.id, &current_tab.url),
            "downloads": &downloads_snapshot,
            "bookmarks": bookmarks_snapshot,
            "history": history_snapshot,
        });
        detached_download_tabs.retain(|(tab_id, _)| downloads.borrow().has_active_for_tab(*tab_id));
        let _ = bar.evaluate_script(&format!("render({data})"));
        if proton_popup_active.load(std::sync::atomic::Ordering::SeqCst) {
            if let Some(view) = proton_popup.as_ref() { raise(view); }
        }
        if let Some(view) = downloads_popup.as_ref() {
            let popup_payload = serde_json::json!({
                "downloads": &downloads_snapshot,
                "theme": &preferences.theme,
                "accent": &preferences.accent,
            }).to_string();
            let _ = view.evaluate_script(&format!("window.updateDownloadsPopup({popup_payload})"));
            raise(view);
        }
        count_refresh_pending = false;
        last_shield_refresh = Instant::now();
    });
}

#[cfg(test)]
mod stabilization_tests {
    use super::*;

    fn record(title: &str, url: &str, visits: u32) -> PageRecord {
        PageRecord {
            title: title.into(),
            url: url.into(),
            visits,
            last_visited: 0,
        }
    }

    fn tab(id: u32) -> Tab {
        Tab {
            id,
            url: format!("https://{id}.example"),
            title: format!("Tab {id}"),
            favicon_uri: None,
            pinned: false,
            audio_playing: false,
            muted: false,
            view: None,
            used: id as u64,
        }
    }

    #[test]
    fn downloads_popup_geometry_stays_inside_client_area_at_common_windows_scales() {
        for scale in [1.0_f64, 1.25, 1.5] {
            let physical =
                tao::dpi::PhysicalSize::new((1920.0 * scale) as u32, (1080.0 * scale) as u32);
            let logical_size: LogicalSize<f64> = physical.to_logical(scale);
            let (x, y, width, height) = downloads_popup_geometry(logical_size, 1880.0, 1040.0);
            assert!(x >= 0.0 && y >= 0.0);
            assert!(width > 0.0 && height >= 120.0);
            assert!(x + width <= logical_size.width + 0.01);
            assert!(y + height <= logical_size.height + 0.01);
        }
    }

    #[test]
    fn downloads_popup_geometry_adapts_to_small_windows_without_overflow() {
        let logical_size = LogicalSize::new(320.0, 180.0);
        let (x, y, width, height) = downloads_popup_geometry(logical_size, 500.0, 500.0);
        assert!(x >= 0.0 && y >= 0.0);
        assert!(width > 0.0 && height >= 120.0);
        assert!(x + width <= logical_size.width + 0.01);
        assert!(y + height <= logical_size.height + 0.01);
    }

    #[test]
    fn localhost_addresses_and_paths_use_http_instead_of_search_or_https() {
        let prefs = Preferences::default();
        assert_eq!(to_url("localhost", &prefs), "http://localhost");
        assert_eq!(to_url("localhost:3000", &prefs), "http://localhost:3000");
        assert_eq!(to_url("localhost/ruta", &prefs), "http://localhost/ruta");
        assert_eq!(
            to_url("localhost:3000/ruta", &prefs),
            "http://localhost:3000/ruta"
        );
        assert_eq!(to_url("127.0.0.1", &prefs), "http://127.0.0.1");
        assert_eq!(to_url("127.0.0.1:8080", &prefs), "http://127.0.0.1:8080");
        assert_eq!(to_url("127.0.0.1/ruta", &prefs), "http://127.0.0.1/ruta");
        assert_eq!(
            to_url("127.0.0.1:8080/ruta", &prefs),
            "http://127.0.0.1:8080/ruta"
        );
        assert_eq!(
            to_url("localhost.example/ruta", &prefs),
            "https://localhost.example/ruta"
        );
    }

    #[test]
    fn history_and_bookmarks_replace_existing_files_without_manual_backup() {
        let dir = temporary_profile_dir("browser-data-save");
        let path = dir.join("history.json");
        fs::write(&path, b"[{invalid old data}]").unwrap();

        let records = VecDeque::from([record("Fortune", "https://example.com/", 2)]);
        BrowserData::save_records(&path, &records);

        let saved: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(saved[0]["title"], "Fortune");
        assert!(!dir.join("history.json.tmp").exists());
        assert!(!dir.join("history.json.replace.bak").exists());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn history_load_recovers_a_legacy_replace_backup_when_primary_is_invalid() {
        let dir = temporary_profile_dir("browser-data-backup-recovery");
        fs::write(dir.join("history.json"), b"{invalid json").unwrap();
        let backup = serde_json::json!([{
            "title": "Recuperado",
            "url": "https://example.com/legacy",
            "visits": 3
        }]);
        fs::write(
            dir.join("history.json.replace.bak"),
            serde_json::to_vec(&backup).unwrap(),
        )
        .unwrap();

        let data = BrowserData::load(&dir);
        assert_eq!(data.history.len(), 1);
        assert_eq!(data.history[0].title, "Recuperado");
        assert_eq!(data.history[0].visits, 3);
        let _ = fs::remove_dir_all(dir);
    }

    fn test_download_store(label: &str) -> DownloadStore {
        let dir = temporary_profile_dir(label);
        DownloadStore {
            entries: VecDeque::new(),
            next_id: 1,
            history_path: dir.join("downloads.json"),
            downloads_dir: dir.join("Downloads"),
            operations: HashMap::new(),
        }
    }

    #[test]
    fn selected_download_destination_updates_active_entry() {
        let mut store = test_download_store("selected-destination");
        let original = std::env::temp_dir().join("fortune-download-original.bin");
        let selected = std::env::temp_dir().join("fortune-download-selected.bin");
        store.start(3, "https://example.com/file.bin".into(), original);
        let id = store.entries.front().unwrap().id;

        assert!(store.set_destination(id, &selected));
        assert_eq!(
            store.entries.front().unwrap().path,
            selected.to_string_lossy()
        );
        assert!(!store.set_destination(id + 100, &selected));

        let _ = fs::remove_dir_all(store.history_path.parent().unwrap());
    }

    #[test]
    fn download_owner_tab_id_survives_history_reload() {
        let dir = temporary_profile_dir("download-owner-persist");
        let mut store = DownloadStore {
            entries: VecDeque::new(),
            next_id: 1,
            history_path: dir.join("downloads.json"),
            downloads_dir: dir.join("Downloads"),
            operations: HashMap::new(),
        };
        let path = dir.join("owned.bin");
        store.start(27, "https://example.com/owned.bin".into(), path.clone());

        let reloaded = DownloadStore::load(&dir);
        let entry = reloaded
            .entries
            .iter()
            .find(|entry| entry.path == path.to_string_lossy())
            .unwrap();
        assert_eq!(entry.tab_id, 27);
        assert_eq!(entry.status, "Interrumpida");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn completion_matches_destination_when_two_downloads_share_url() {
        let mut store = test_download_store("same-url");
        let url = "https://example.com/archive.zip";
        let first = std::env::temp_dir().join("fortune-download-first.zip");
        let second = std::env::temp_dir().join("fortune-download-second.zip");
        store.start(11, url.into(), first.clone());
        store.start(12, url.into(), second.clone());

        let first_id = store
            .entries
            .iter()
            .find(|entry| entry.path == first.to_string_lossy())
            .unwrap()
            .id;
        store.apply_state(first_id, "Completada", Some(first.clone()), 100, 100, false);

        let completed = store
            .entries
            .iter()
            .find(|entry| entry.path == first.to_string_lossy())
            .unwrap();
        let active = store
            .entries
            .iter()
            .find(|entry| entry.path == second.to_string_lossy())
            .unwrap();
        assert_eq!(completed.status, "Completada");
        assert_eq!(active.status, "En curso");
        assert_eq!(completed.tab_id, 11);
        assert_eq!(active.tab_id, 12);
        let _ = fs::remove_dir_all(store.history_path.parent().unwrap());
    }

    #[test]
    fn cancelled_same_url_completion_does_not_fail_another_download() {
        let mut store = test_download_store("same-url-cancelled");
        let url = "https://example.com/archive.zip";
        let cancelled_path = std::env::temp_dir().join("fortune-download-cancelled.zip");
        let active_path = std::env::temp_dir().join("fortune-download-still-active.zip");
        // La segunda descarga se inicia última y ocupa la siguiente operación pendiente.
        store.start(7, url.into(), active_path.clone());
        store.start(7, url.into(), cancelled_path.clone());

        // Simula dos DownloadStarting con la misma URL y sin ruta disponible:
        // cada operación recibe un download_id interno distinto.
        let cancelled_id = store.active_id_for_download(7, url, "").unwrap();
        store.mark_operation_attached(cancelled_id);
        let active_id = store.active_id_for_download(7, url, "").unwrap();
        assert_ne!(cancelled_id, active_id);
        store.mark_operation_attached(active_id);

        // El StateChanged de la cancelada no usa URL ni ruta para encontrar la fila.
        store.apply_state(cancelled_id, "Cancelada", None, 0, 0, false);

        let cancelled = store
            .entries
            .iter()
            .find(|entry| entry.path == cancelled_path.to_string_lossy())
            .unwrap();
        let active = store
            .entries
            .iter()
            .find(|entry| entry.path == active_path.to_string_lossy())
            .unwrap();
        assert_eq!(cancelled.status, "Cancelada");
        assert_eq!(active.status, "En curso");
        let _ = fs::remove_dir_all(store.history_path.parent().unwrap());
    }

    #[test]
    fn pause_and_resume_follow_state_changed_and_keep_operation_reusable() {
        let mut store = test_download_store("pause-resume");
        let path = std::env::temp_dir().join("fortune-download-pause-resume.bin");
        store.start(9, "https://example.com/large.bin".into(), path.clone());
        let id = store.entries.front().unwrap().id;

        let paused = download_status_from_webview_state(
            COREWEBVIEW2_DOWNLOAD_STATE_INTERRUPTED,
            COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_USER_PAUSED,
        );
        assert_eq!(paused, Some("Pausada"));
        store.apply_state(id, paused.unwrap(), Some(path.clone()), 40, 100, true);
        assert_eq!(store.entries.front().unwrap().status, "Pausada");
        assert!(store.entries.front().unwrap().can_resume);
        assert!(store.has_active_for_tab(9));

        // Resume() no cambia el estado local; el siguiente StateChanged sí.
        let resumed = download_status_from_webview_state(
            COREWEBVIEW2_DOWNLOAD_STATE_IN_PROGRESS,
            COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_NONE,
        );
        assert_eq!(resumed, Some("En curso"));
        store.apply_state(id, resumed.unwrap(), Some(path.clone()), 40, 100, false);
        assert_eq!(store.entries.front().unwrap().status, "En curso");
        assert!(!store.entries.front().unwrap().can_resume);
        let _ = fs::remove_dir_all(store.history_path.parent().unwrap());
    }

    #[test]
    fn active_paused_and_resumable_downloads_keep_their_operations() {
        assert!(should_retain_download_operation("En curso", false));
        assert!(should_retain_download_operation("Pausada", false));
        assert!(should_retain_download_operation("Interrumpida", true));
        assert!(!should_retain_download_operation("Completada", false));
        assert!(!should_retain_download_operation("Cancelada", false));
        assert!(!should_retain_download_operation("Interrumpida", false));
    }

    #[test]
    fn user_cancelled_and_user_paused_are_distinct_interrupt_reasons() {
        assert_eq!(
            download_status_from_webview_state(
                COREWEBVIEW2_DOWNLOAD_STATE_INTERRUPTED,
                COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_USER_CANCELED,
            ),
            Some("Cancelada")
        );
        assert_eq!(
            download_status_from_webview_state(
                COREWEBVIEW2_DOWNLOAD_STATE_INTERRUPTED,
                COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_USER_PAUSED,
            ),
            Some("Pausada")
        );
    }

    #[test]
    fn command_line_url_validation_accepts_only_http_and_https() {
        assert_eq!(
            validated_launch_url("https://example.com/path").as_deref(),
            Some("https://example.com/path")
        );
        assert_eq!(
            validated_launch_url("http://example.com").as_deref(),
            Some("http://example.com/")
        );
        assert_eq!(validated_launch_url("file:///C:/secret.txt"), None);
        assert_eq!(validated_launch_url("javascript:alert(1)"), None);
        assert_eq!(validated_launch_url("not a URL"), None);
        assert_eq!(
            validated_launch_url(&"https://example.com/".repeat(300)),
            None
        );
    }

    #[test]
    fn browser_shortcuts_cover_page_navigation_and_tabs() {
        assert_eq!(
            browser_shortcut_command(0x54, true, false).as_deref(),
            Some("new")
        );
        assert_eq!(
            browser_shortcut_command(0x57, true, false).as_deref(),
            Some("close")
        );
        assert_eq!(
            browser_shortcut_command(0x4C, true, false).as_deref(),
            Some("focus-address")
        );
        assert_eq!(
            browser_shortcut_command(0x44, true, false).as_deref(),
            Some("bookmark-add")
        );
        assert_eq!(
            browser_shortcut_command(0x4A, true, false).as_deref(),
            Some("panel downloads")
        );
        assert_eq!(
            browser_shortcut_command(0x09, true, false).as_deref(),
            Some("tab-next")
        );
        assert_eq!(
            browser_shortcut_command(0x09, true, true).as_deref(),
            Some("tab-prev")
        );
        assert_eq!(
            browser_shortcut_command(0x54, true, true).as_deref(),
            Some("reopen")
        );
        assert_eq!(
            browser_shortcut_command(0x39, true, false).as_deref(),
            Some("tab-index 9")
        );
        assert_eq!(
            browser_shortcut_command(0x75, false, false).as_deref(),
            Some("focus-address")
        );
        assert_eq!(browser_shortcut_command(0x75, true, false), None);
        assert_eq!(browser_shortcut_command(0x54, false, false), None);
    }

    #[test]
    fn session_restore_rejects_non_web_urls_and_limits_tab_count() {
        let dir = temporary_profile_dir("session");
        let tabs=(0..80).map(|index|serde_json::json!({"url":format!("https://example.com/{index}"),"title":format!("Tab {index}")})).chain([serde_json::json!({"url":"file:///C:/private.txt","title":"Local"})]).collect::<Vec<_>>();
        fs::write(
            dir.join("session.json"),
            serde_json::to_vec(&serde_json::json!({"current":999,"tabs":tabs})).unwrap(),
        )
        .unwrap();
        let (restored, current) = load_session(&dir);
        assert_eq!(restored.len(), 64);
        assert_eq!(current, 63);
        assert_eq!(restored[0].0, "https://example.com/0");
        assert_eq!(load_session(&temporary_profile_dir("missing")).0.len(), 0);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn fullscreen_toast_uses_popover_top_layer_for_video_fullscreen() {
        let script = download_toast_script("Descarga completada", false);
        assert!(script.contains("setAttribute('popover','manual')"));
        assert!(script.contains("showPopover()"));
        assert!(script.contains("hidePopover()"));
    }

    #[test]
    fn failed_completion_does_not_leave_download_in_progress() {
        let mut store = test_download_store("failed");
        let url = "https://example.com/file.bin";
        let path = std::env::temp_dir().join("fortune-download-failed.bin");
        store.start(3, url.into(), path.clone());

        let id = store
            .entries
            .iter()
            .find(|entry| entry.path == path.to_string_lossy())
            .unwrap()
            .id;
        store.apply_state(id, "Interrumpida", Some(path.clone()), 0, 0, false);

        let entry = store
            .entries
            .iter()
            .find(|entry| entry.path == path.to_string_lossy())
            .unwrap();
        assert_eq!(entry.status, "Interrumpida");
        let _ = fs::remove_dir_all(store.history_path.parent().unwrap());
    }

    #[test]
    fn closing_download_owner_keeps_its_download_active() {
        let mut store = test_download_store("tab-close");
        let path = std::env::temp_dir().join("fortune-download-tab-close.bin");
        let other_path = std::env::temp_dir().join("fortune-download-other-tab.bin");
        store.start(42, "https://example.com/file.bin".into(), path.clone());
        store.start(
            43,
            "https://example.com/other.bin".into(),
            other_path.clone(),
        );
        // Cerrar la pestaña ya no cancela la descarga; la vista se conserva aparte.
        assert!(store.has_active_for_tab(42));
        let entry = store
            .entries
            .iter()
            .find(|entry| entry.path == path.to_string_lossy())
            .unwrap();
        let other = store
            .entries
            .iter()
            .find(|entry| entry.path == other_path.to_string_lossy())
            .unwrap();
        assert_eq!(entry.status, "En curso");
        assert_eq!(other.status, "En curso");
        assert_eq!(other.tab_id, 43);
        assert!(store
            .entries
            .iter()
            .any(|item| item.status == "En curso" && item.tab_id == 42));
        let _ = fs::remove_dir_all(store.history_path.parent().unwrap());
    }

    #[test]
    fn favicon_uri_only_allows_http_and_https_without_credentials() {
        assert_eq!(
            safe_favicon_uri("https://example.com/favicon.ico").as_deref(),
            Some("https://example.com/favicon.ico")
        );
        assert_eq!(
            safe_favicon_uri("http://example.com/icon.png").as_deref(),
            Some("http://example.com/icon.png")
        );
        assert_eq!(safe_favicon_uri("data:image/png;base64,AAAA"), None);
        assert_eq!(safe_favicon_uri("file:///C:/favicon.ico"), None);
        assert_eq!(safe_favicon_uri("javascript:alert(1)"), None);
        assert_eq!(
            safe_favicon_uri("https://user:pass@example.com/favicon.ico"),
            None
        );
    }

    #[test]
    fn suggestions_deduplicate_search_terms_and_keep_visit_count() {
        let history = vec![
            record("Buscar A", "https://www.google.com/search?q=Fortune", 3),
            record("Buscar B", "https://www.bing.com/search?q=fortune", 2),
            record("Sitio", "https://fortune.example/", 1),
        ]
        .into_iter()
        .collect();
        let results = build_history_suggestions(&history, &VecDeque::new(), "fortune");
        assert_eq!(results.len(), 2);
        assert_eq!(results[0]["value"], "Fortune");
        assert_eq!(results[0]["visits"], 5);
        assert_eq!(results[0]["search"], true);
    }

    #[test]
    fn bookmark_suggestions_are_prioritized_and_deduplicated_against_history() {
        let history: VecDeque<_> = vec![
            record("Visita frecuente", "https://fortune.example/", 5),
            record("Fortune Docs", "https://docs.fortune.example/", 1),
        ]
        .into_iter()
        .collect();
        let bookmarks: VecDeque<_> =
            vec![record("Fortune guardado", "https://fortune.example/", 1)]
                .into_iter()
                .collect();

        let results = build_history_suggestions(&history, &bookmarks, "fortune");

        assert_eq!(results.len(), 2);
        assert_eq!(results[0]["kind"], "Marcador");
        assert_eq!(results[0]["label"], "Fortune guardado");
        assert_eq!(results[0]["url"], "https://fortune.example/");
        assert_eq!(results[0]["visits"], 6);
    }

    #[test]
    fn suggestions_filter_in_rust_and_keep_maximum() {
        let history: VecDeque<_> = (0..300)
            .map(|index| {
                record(
                    &format!("Example {index}"),
                    &format!("https://example.com/{index}"),
                    index + 1,
                )
            })
            .collect();
        let results = build_history_suggestions(&history, &VecDeque::new(), "example.com/29");
        assert!(results.len() <= MAX_HISTORY_SUGGESTIONS);
        assert!(results.iter().all(|item| item["url"]
            .as_str()
            .unwrap_or("")
            .contains("example.com/29")));
    }

    fn temporary_profile_dir(label: &str) -> PathBuf {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "fortune-profile-{label}-{}-{stamp}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("crear carpeta temporal de prueba");
        dir
    }

    #[test]
    fn migrates_legacy_single_profile_without_changing_browser_data_path() {
        let dir = temporary_profile_dir("migration");
        fs::write(dir.join("profile-avatar.webp"), b"legacy-avatar").unwrap();
        let mut prefs = Preferences {
            profile_name: "Perfil anterior".into(),
            ..Preferences::default()
        };
        let store = ProfileStore::load(&dir, &mut prefs);
        assert_eq!(store.active_id.as_deref(), Some("profile-1"));
        assert_eq!(prefs.profile_name, "Perfil anterior");
        assert!(dir.join("profiles.json").is_file());
        assert!(ProfileStore::avatar_path(&dir, "profile-1").is_file());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn next_profile_id_is_repaired_from_existing_ids() {
        let dir = temporary_profile_dir("next-id");
        fs::write(dir.join("profiles.json"), r#"{"version":1,"next_id":1,"active_id":"profile-7","profiles":[{"id":"profile-7","name":"Siete"}]}"#).unwrap();
        let mut prefs = Preferences::default();
        let mut store = ProfileStore::load(&dir, &mut prefs);
        assert_eq!(store.next_id, 8);
        store.create(&dir, "Ocho".into(), None, &mut prefs).unwrap();
        assert_eq!(store.active_id.as_deref(), Some("profile-8"));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn corrupt_profile_json_is_backed_up_before_legacy_migration() {
        let dir = temporary_profile_dir("corrupt");
        fs::write(dir.join("profiles.json"), b"{not-json").unwrap();
        let mut prefs = Preferences {
            profile_name: "Perfil recuperado".into(),
            ..Preferences::default()
        };
        let store = ProfileStore::load(&dir, &mut prefs);
        assert!(dir.join("profiles.json.corrupt.bak").is_file());
        assert_eq!(store.active_id.as_deref(), Some("profile-1"));
        assert_eq!(prefs.profile_name, "Perfil recuperado");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn new_tab_receives_active_profile_name_as_json_data() {
        let prefs = Preferences {
            profile_name: "Fortune Tester".into(),
            ..Preferences::default()
        };
        let html = build_new_tab_html(&prefs);
        assert!(html.contains(r#""profileName":"Fortune Tester""#));
        assert!(html.contains("welcomeName=(CONFIG.profileName||'').trim();"));
    }

    #[test]
    fn reordering_preserves_active_tab_by_id() {
        let mut tabs = vec![tab(1), tab(2), tab(3)];
        let mut current = 1usize;
        assert!(reorder_tabs(&mut tabs, &mut current, 1, 3, true));
        assert_eq!(
            tabs.iter().map(|tab| tab.id).collect::<Vec<_>>(),
            vec![2, 3, 1]
        );
        assert_eq!(tabs[current].id, 2);
    }

    #[test]
    fn reordering_unknown_tab_is_ignored() {
        let mut tabs = vec![tab(1), tab(2)];
        let mut current = 0usize;
        assert!(!reorder_tabs(&mut tabs, &mut current, 9, 2, false));
        assert_eq!(
            tabs.iter().map(|tab| tab.id).collect::<Vec<_>>(),
            vec![1, 2]
        );
        assert_eq!(tabs[current].id, 1);
    }

    #[test]
    fn reordering_initial_tab_id_zero_is_supported() {
        let mut tabs = vec![tab(0), tab(1), tab(2)];
        let mut current = 0usize;
        assert!(reorder_tabs(&mut tabs, &mut current, 0, 2, true));
        assert_eq!(
            tabs.iter().map(|tab| tab.id).collect::<Vec<_>>(),
            vec![1, 2, 0]
        );
        assert_eq!(tabs[current].id, 0);
    }
}
