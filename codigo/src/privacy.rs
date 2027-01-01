use std::{
    fs, io,
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const PRIVATE_PREFIX: &str = "session-";

pub fn cleanup_stale_private_profiles(root: &Path) -> io::Result<()> {
    fs::create_dir_all(root)?;
    let now = SystemTime::now();
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        if !entry
            .file_name()
            .to_string_lossy()
            .starts_with(PRIVATE_PREFIX)
            || !entry.file_type()?.is_dir()
        {
            continue;
        }
        let stale = entry
            .metadata()
            .ok()
            .and_then(|metadata| metadata.modified().ok())
            .and_then(|modified| now.duration_since(modified).ok())
            .is_some_and(|age| age > Duration::from_secs(24 * 60 * 60));
        if stale {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
    Ok(())
}

pub fn create_private_profile(root: &Path) -> io::Result<PathBuf> {
    fs::create_dir_all(root)?;
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    for suffix in 0..32u8 {
        let name = if suffix == 0 {
            format!("{PRIVATE_PREFIX}{}-{stamp}", std::process::id())
        } else {
            format!("{PRIVATE_PREFIX}{}-{stamp}-{suffix}", std::process::id())
        };
        let profile = root.join(name);
        match fs::create_dir(&profile) {
            Ok(()) => return Ok(profile),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "No se pudo reservar un perfil privado temporal",
    ))
}

pub fn copy_filter_lists(normal_data: &Path, private_profile: &Path) -> io::Result<()> {
    let source = normal_data.join("lists");
    if !source.is_dir() {
        return Ok(());
    }
    let destination = private_profile.join("lists");
    fs::create_dir_all(&destination)?;
    for name in ["easylist.txt", "easyprivacy.txt", "brave-resources.json"] {
        let from = source.join(name);
        if from.is_file() {
            fs::copy(from, destination.join(name))?;
        }
    }
    Ok(())
}

pub fn remove_private_profile(root: &Path, profile: &Path) {
    let valid = profile.parent() == Some(root)
        && profile
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with(PRIVATE_PREFIX));
    if valid {
        let _ = fs::remove_dir_all(profile);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_profile_lifecycle_is_scoped_to_session_root() {
        let root =
            std::env::temp_dir().join(format!("fortune-private-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();

        let unrelated = root.join("keep-me");
        fs::create_dir(&unrelated).unwrap();
        remove_private_profile(&root, &unrelated);
        assert!(unrelated.is_dir());

        let profile = create_private_profile(&root).unwrap();
        assert!(profile.is_dir());
        remove_private_profile(&root, &profile);
        assert!(!profile.exists());

        cleanup_stale_private_profiles(&root).unwrap();
        fs::remove_dir_all(root).unwrap();
    }
}
