//! Read the desktop's accessibility preferences at launch with local OS tools.

/// Returns (high contrast, reduced motion). Missing settings leave the app preferences in effect.
pub(crate) fn preferences() -> (bool, bool) {
    #[cfg(windows)]
    {
        let contrast = registry_value(r"HKCU\Control Panel\Accessibility\HighContrast", "Flags")
            .and_then(|flags| flags.parse::<u32>().ok())
            .is_some_and(|flags| flags & 1 != 0);
        let motion = registry_value(r"HKCU\Control Panel\Desktop\WindowMetrics", "MinAnimate").as_deref() == Some("0");
        (contrast, motion)
    }
    #[cfg(target_os = "macos")]
    {
        let enabled = |key| command_value("/usr/bin/defaults", &["read", "com.apple.universalaccess", key]).as_deref() == Some("1");
        (enabled("increaseContrast"), enabled("reduceMotion"))
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let setting = |schema, key| command_value("gsettings", &["get", schema, key]);
        let contrast = setting("org.gnome.desktop.a11y.interface", "high-contrast").as_deref() == Some("true")
            || setting("org.gnome.desktop.interface", "gtk-theme").as_deref() == Some("'HighContrast'");
        let motion = setting("org.gnome.desktop.interface", "enable-animations").as_deref() == Some("false");
        (contrast, motion)
    }
    #[cfg(not(any(windows, unix)))]
    {
        (false, false)
    }
}

#[cfg(windows)]
fn registry_value(key: &str, name: &str) -> Option<String> {
    use std::os::windows::process::CommandExt as _;

    let system_root = std::env::var("SystemRoot").ok();
    let windir = std::env::var("windir").ok();
    let dir = crate::opener::windows_dir(system_root.as_deref(), windir.as_deref());
    let reg = std::path::PathBuf::from(dir).join("System32").join("reg.exe");
    let output = std::process::Command::new(reg)
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .args(["query", key, "/v", name])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8_lossy(&output.stdout).lines().find_map(|line| {
        let mut fields = line.split_ascii_whitespace();
        if fields.next()? == name && fields.next()? == "REG_SZ" { fields.next().map(str::to_owned) } else { None }
    })
}

#[cfg(unix)]
fn command_value(program: &str, args: &[&str]) -> Option<String> {
    let output = std::process::Command::new(program).args(args).output().ok()?;
    output.status.success().then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}
