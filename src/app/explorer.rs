//! "Open in ftty" in Explorer's right-click menu, per user (HKCU, no admin).
//! Windows only; elsewhere these are no-ops.

/// Folder passed with `--cwd <dir>` (Explorer's "Open in ftty").
pub(crate) fn startup_dir() -> Option<String> {
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--cwd" {
            return args.next().filter(|dir| !dir.is_empty());
        }
    }
    None
}

/// Writes the Explorer verbs for the folder background and for folders.
/// Idempotent: rewrites the same values on each start, so a moved exe fixes
/// itself on the next launch.
#[cfg(windows)]
pub(crate) fn register() {
    use std::os::windows::process::CommandExt;
    use std::process::Command;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let exe = exe.display().to_string();
    let reg = |args: &[&str]| {
        let _ = Command::new("reg")
            .arg("add")
            .args(args)
            .arg("/f")
            .creation_flags(CREATE_NO_WINDOW)
            .status();
    };
    // Explorer fills %V with the folder for the background, %1 for a folder.
    for (key, arg) in [
        (
            r"HKCU\Software\Classes\Directory\Background\shell\ftty",
            "%V",
        ),
        (r"HKCU\Software\Classes\Directory\shell\ftty", "%1"),
    ] {
        reg(&[key, "/ve", "/d", "Open in ftty"]);
        reg(&[key, "/v", "Icon", "/d", &exe]);
        let command = format!("\"{exe}\" --cwd \"{arg}\"");
        reg(&[&format!(r"{key}\command"), "/ve", "/d", &command]);
    }
}

#[cfg(not(windows))]
pub(crate) fn register() {}
