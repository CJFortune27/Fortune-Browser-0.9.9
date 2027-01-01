use super::atomic_write;
use std::{
    fs,
    path::{Path, PathBuf},
};

pub(super) const MAX_WALLPAPER_DATA_URL: usize = 6 * 1024 * 1024;

#[derive(Clone)]
pub(super) struct Preferences {
    pub(super) search: String,
    pub(super) theme: String,
    /// Color propio "#rrggbb"; vacío = el del tema.
    pub(super) accent: String,
    pub(super) wallpaper_data_url: Option<String>,
    pub(super) profile_name: String,
    pub(super) profile_prompt_dismissed: bool,
    pub(super) restore_session: bool,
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
    pub(super) fn load(data_dir: &Path) -> Self {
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

    pub(super) fn save(&self, data_dir: &Path) {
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
pub(super) struct ProfileStore {
    profiles: Vec<LocalProfile>,
    pub(super) active_id: Option<String>,
    pub(super) next_id: u32,
}

impl ProfileStore {
    fn valid_id(id: &str) -> bool {
        id.strip_prefix("profile-")
            .is_some_and(|suffix| !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit()))
    }

    pub(super) fn avatar_path(data_dir: &Path, id: &str) -> PathBuf {
        data_dir.join("profiles").join(format!("{id}.webp"))
    }

    pub(super) fn load(data_dir: &Path, prefs: &mut Preferences) -> Self {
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

    pub(super) fn list_json(&self) -> serde_json::Value {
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

    pub(super) fn create(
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

    pub(super) fn update_active(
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

    pub(super) fn switch(
        &mut self,
        data_dir: &Path,
        id: &str,
        prefs: &mut Preferences,
    ) -> Result<(), String> {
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

    pub(super) fn logout(
        &mut self,
        data_dir: &Path,
        prefs: &mut Preferences,
    ) -> Result<(), String> {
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
pub(super) const THEMES: [&str; 14] = ["wine", "midnight", "ocean", "light", "midnight-wine", "obsidian", "crimson", "gold", "emerald", "arctic", "amethyst", "graphite", "rosewood", "deep-ocean"];

pub(super) fn is_color(value: &str) -> bool {
    value.len() == 7 && value.starts_with('#') && value[1..].bytes().all(|b| b.is_ascii_hexdigit())
}

pub(super) fn is_allowed_wallpaper(value: &str) -> bool {
    value.starts_with("data:image/png;base64,")
        || value.starts_with("data:image/jpeg;base64,")
        || value.starts_with("data:image/webp;base64,")
}

pub(super) fn decode_base64(input: &str) -> Option<Vec<u8>> {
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
