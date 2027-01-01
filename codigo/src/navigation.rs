use url::Url;

pub fn browser_shortcut_command(key: u32, control: bool, shift: bool) -> Option<String> {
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
        0x4E if shift => Some("private-new".into()),
        0x31..=0x39 => Some(format!("tab-index {}", key - 0x30)),
        _ => None,
    }
}

pub fn validated_launch_url(argument: &str) -> Option<String> {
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

pub fn command_line_urls() -> Vec<String> {
    std::env::args()
        .skip(1)
        .filter_map(|argument| validated_launch_url(&argument))
        .take(8)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcut_mapping_preserves_navigation_commands() {
        assert_eq!(
            browser_shortcut_command(0x4E, true, true).as_deref(),
            Some("private-new")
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
            browser_shortcut_command(0x52, true, false).as_deref(),
            Some("reload")
        );
    }

    #[test]
    fn external_launch_rejects_non_web_schemes() {
        assert!(validated_launch_url("https://example.com").is_some());
        assert!(validated_launch_url("http://example.com").is_some());
        assert_eq!(validated_launch_url("file:///C:/private.txt"), None);
        assert_eq!(validated_launch_url("javascript:alert(1)"), None);
    }
}
