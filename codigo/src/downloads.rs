use super::atomic_write;
use std::{
    collections::{HashMap, VecDeque},
    fs,
    path::{Path, PathBuf},
};
use url::Url;
use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2DownloadOperation;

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

#[derive(Clone)]
pub(super) struct DownloadEntry {
    pub(super) is_private: bool,
    pub(super) id: u64,
    pub(super) tab_id: u32,
    pub(super) url: String,
    pub(super) path: String,
    pub(super) status: String,
    pub(super) received_bytes: u64,
    pub(super) total_bytes: u64,
    pub(super) can_resume: bool,
    pub(super) operation_attached: bool,
}

pub(super) struct DownloadStore {
    pub(super) entries: VecDeque<DownloadEntry>,
    pub(super) next_id: u64,
    pub(super) history_path: PathBuf,
    pub(super) downloads_dir: PathBuf,
    pub(super) operations: HashMap<u64, ICoreWebView2DownloadOperation>,
}

impl DownloadStore {
    pub(super) fn load(data_dir: &Path) -> Self {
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
                                is_private: false,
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

    pub(super) fn destination(&self, url: &str, suggested: &Path) -> PathBuf {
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

    pub(super) fn set_destination(&mut self, id: u64, path: &Path) -> bool {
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

    #[cfg(test)]
    #[cfg(test)]
    pub(super) fn start(&mut self, tab_id: u32, url: String, path: PathBuf) {
        self.start_with_privacy(tab_id, url, path, false);
    }

    pub(super) fn start_with_privacy(
        &mut self,
        tab_id: u32,
        url: String,
        path: PathBuf,
        is_private: bool,
    ) {
        let entry = DownloadEntry {
            id: self.next_id,
            is_private,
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

    pub(super) fn apply_state(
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

    pub(super) fn save(&self) {
        let value = self.entries.iter().filter(|entry| !entry.is_private).map(|entry| serde_json::json!({
            "id": entry.id, "tab_id": entry.tab_id, "url": entry.url, "path": entry.path, "status": entry.status,
            "received_bytes": entry.received_bytes, "total_bytes": entry.total_bytes, "can_resume": entry.can_resume,
        })).collect::<Vec<_>>();
        if let Ok(bytes) = serde_json::to_vec_pretty(&value) {
            let _ = atomic_write(&self.history_path, &bytes);
        }
    }

    pub(super) fn snapshot(&self, is_private: bool) -> Vec<serde_json::Value> {
        self.entries.iter().filter(|entry| entry.is_private == is_private).map(|entry| serde_json::json!({
            "id": entry.id, "tab_id": entry.tab_id, "url": entry.url, "path": entry.path, "name": Path::new(&entry.path).file_name().and_then(|v| v.to_str()).unwrap_or("Descarga"),
            "status": entry.status,
            "received": entry.received_bytes, "total": entry.total_bytes, "canResume": entry.can_resume,
            "percent": entry.received_bytes.saturating_mul(100).checked_div(entry.total_bytes).unwrap_or(0).min(100),
        })).collect()
    }

    pub(super) fn active_id_for_download(&self, tab_id: u32, url: &str, path: &str) -> Option<u64> {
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

    pub(super) fn has_active_for_tab(&self, tab_id: u32) -> bool {
        self.entries.iter().any(|entry| {
            entry.tab_id == tab_id
                && (entry.status == "En curso" || entry.status == "Pausada" || entry.can_resume)
        })
    }
    pub(super) fn has_active(&self) -> bool {
        self.entries.iter().any(|entry| {
            entry.status == "En curso" || entry.status == "Pausada" || entry.can_resume
        })
    }

    pub(super) fn has_active_private(&self) -> bool {
        self.entries.iter().any(|entry| {
            entry.is_private
                && (entry.status == "En curso" || entry.status == "Pausada" || entry.can_resume)
        })
    }

    pub(super) fn clear_private_entries(&mut self) {
        let ids = self
            .entries
            .iter()
            .filter(|entry| entry.is_private)
            .map(|entry| entry.id)
            .collect::<Vec<_>>();
        for id in ids {
            self.operations.remove(&id);
        }
        self.entries.retain(|entry| !entry.is_private);
        self.save();
    }
    pub(super) fn url_for(&self, id: u64) -> Option<String> {
        self.entries
            .iter()
            .find(|entry| entry.id == id)
            .map(|entry| entry.url.clone())
    }

    pub(super) fn register_operation(
        &mut self,
        id: u64,
        operation: ICoreWebView2DownloadOperation,
    ) {
        self.operations.insert(id, operation);
        if let Some(entry) = self.entries.iter_mut().find(|entry| entry.id == id) {
            entry.operation_attached = true;
        }
    }

    #[cfg(test)]
    #[cfg(test)]
    pub(super) fn mark_operation_attached(&mut self, id: u64) {
        if let Some(entry) = self.entries.iter_mut().find(|entry| entry.id == id) {
            entry.operation_attached = true;
        }
    }

    pub(super) fn pause(&mut self, id: u64) -> bool {
        let succeeded = self
            .operations
            .get(&id)
            .map(|operation| unsafe { operation.Pause().is_ok() })
            .unwrap_or(false);
        // StateChanged confirma la pausa; Pause() por sí solo no fija el estado.
        succeeded
    }

    pub(super) fn resume(&mut self, id: u64) -> bool {
        let succeeded = self
            .operations
            .get(&id)
            .map(|operation| unsafe { operation.Resume().is_ok() })
            .unwrap_or(false);
        // StateChanged confirma el retorno a IN_PROGRESS; la operación se conserva.
        succeeded
    }

    pub(super) fn cancel(&mut self, id: u64) -> bool {
        let succeeded = self
            .operations
            .get(&id)
            .map(|operation| unsafe { operation.Cancel().is_ok() })
            .unwrap_or(false);
        // Cancel() es asíncrono. StateChanged confirmará USER_CANCELED.
        succeeded
    }

    pub(super) fn update_progress(&mut self, id: u64, received: u64, total: u64) {
        if let Some(entry) = self
            .entries
            .iter_mut()
            .find(|entry| entry.id == id && entry.status == "En curso")
        {
            entry.received_bytes = received;
            entry.total_bytes = total;
        }
    }

    pub(super) fn path_for(&self, id: u64) -> Option<PathBuf> {
        self.entries
            .iter()
            .find(|entry| entry.id == id)
            .map(|entry| PathBuf::from(&entry.path))
    }

    pub(super) fn clear_finished(&mut self, is_private: bool) {
        self.entries.retain(|entry| {
            entry.is_private != is_private
                || entry.status == "En curso"
                || entry.status == "Pausada"
                || entry.can_resume
        });
        self.save();
    }
}

pub(super) fn should_retain_download_operation(status: &str, can_resume: bool) -> bool {
    status == "En curso" || status == "Pausada" || can_resume
}
