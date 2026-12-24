//! Things that talk to Windows itself: opening a file, showing it in Explorer,
//! choosing a folder. The extension only ever passes a job number; the path
//! comes from our own history, so a web page can't open arbitrary files.

use std::io;
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

/// Starts a program so that it outlives us.
///
/// Firefox runs the native host inside a Windows "job" that can take down
/// everything the host started once the host exits. Breaking away from that job
/// (like the download runner does) avoids it. We also wait a moment for
/// explorer.exe to hand the request to the running desktop and exit, so we
/// don't disappear mid-handover.
#[allow(unused_mut)]
fn launch(mut cmd: Command) -> io::Result<()> {
    // Our stdout is the line to the browser: a player that prints something must not end up in there.
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(windows)]
    let mut child = {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
        cmd.creation_flags(DETACHED_PROCESS | CREATE_BREAKAWAY_FROM_JOB);
        match cmd.spawn() {
            Ok(child) => child,
            Err(_) => {
                // Windows refused to break away: start it normally instead.
                cmd.creation_flags(DETACHED_PROCESS);
                cmd.spawn()?
            }
        }
    };
    #[cfg(not(windows))]
    let mut child = cmd.spawn()?;

    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        match child.try_wait() {
            Ok(None) => thread::sleep(Duration::from_millis(50)),
            _ => return Ok(()),
        }
    }
    reap(child);
    Ok(())
}

/// Takes note when a program we started ends. Linux keeps the remains of one until then, and the browser can keep us
/// running for days.
pub fn reap(mut child: std::process::Child) {
    thread::spawn(move || {
        let _ = child.wait();
    });
}

/// "Folder" in Yile instead (`yile --tab <path>`): a file is selected in its folder.
pub fn show_in_yile(yile: &Path, path: &Path) -> io::Result<()> {
    launch(crate::yile::command(yile, path))
}

#[cfg(windows)]
pub fn open(path: &Path) -> io::Result<()> {
    use std::os::windows::process::CommandExt;
    // Explorer opens a file with whatever program is associated with it. Always in quotes: Explorer splits its
    // command line at commas too, so "a,b.mp4" without them opens the Documents folder instead.
    let mut cmd = Command::new("explorer.exe");
    cmd.raw_arg(format!("\"{}\"", path.display()));
    launch(cmd)
}

#[cfg(windows)]
pub fn reveal(path: &Path) -> io::Result<()> {
    use std::os::windows::process::CommandExt;
    // Explorer wants exactly:  /select,"C:\some folder\file.mp4"
    let mut cmd = Command::new("explorer.exe");
    cmd.raw_arg(format!("/select,\"{}\"", path.display()));
    launch(cmd)
}

#[cfg(not(windows))]
pub fn open(path: &Path) -> io::Result<()> {
    let mut cmd = Command::new("xdg-open");
    cmd.arg(path);
    launch(cmd)
}

/// Asks the desktop's own file manager to show the file, selected (Dolphin, Nautilus, Nemo...). False if there is
/// none that can.
#[cfg(not(windows))]
fn show_in_file_manager(path: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let mut uri = String::from("file://");
    for b in path.as_os_str().as_bytes() {
        if b.is_ascii_alphanumeric() || b"/-_.~".contains(b) {
            uri.push(*b as char);
        } else {
            uri += &format!("%{b:02X}");
        }
    }
    Command::new("dbus-send")
        .args(["--session", "--print-reply", "--reply-timeout=8000", "--dest=org.freedesktop.FileManager1"])
        .args(["/org/freedesktop/FileManager1", "org.freedesktop.FileManager1.ShowItems"])
        .args([format!("array:string:{uri}"), "string:".into()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

#[cfg(not(windows))]
pub fn reveal(path: &Path) -> io::Result<()> {
    if show_in_file_manager(path) {
        return Ok(());
    }
    let mut cmd = Command::new("xdg-open");
    cmd.arg(path.parent().unwrap_or(path));
    launch(cmd)
}

/// Windows "choose a folder" dialog. Ok(None) means the user cancelled.
/// The dialog is owned by an invisible top-most window so it comes to the front
/// instead of hiding behind Firefox.
#[cfg(windows)]
pub fn pick_folder(start: &str) -> Result<Option<String>, String> {
    use std::os::windows::process::CommandExt;
    const SCRIPT: &str = r#"
[Console]::OutputEncoding = New-Object System.Text.UTF8Encoding $false
Add-Type -AssemblyName System.Windows.Forms
$owner = New-Object System.Windows.Forms.Form -Property @{ TopMost = $true }
$dialog = New-Object System.Windows.Forms.FolderBrowserDialog
$dialog.Description = 'Choose a folder'
$dialog.ShowNewFolderButton = $true
if ($env:REYNARD_START -and (Test-Path -LiteralPath $env:REYNARD_START)) { $dialog.SelectedPath = $env:REYNARD_START }
if ($dialog.ShowDialog($owner) -eq [System.Windows.Forms.DialogResult]::OK) { Write-Output $dialog.SelectedPath }
"#;
    let out = Command::new("powershell.exe")
        .args(["-NoProfile", "-STA", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", SCRIPT])
        .env("REYNARD_START", start)
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW (the dialog itself still shows)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map_err(|e| format!("could not open the folder dialog: {e}"))?;
    let text = String::from_utf8_lossy(&out.stdout);
    let path = text.trim().trim_start_matches('\u{feff}').trim();
    Ok(if path.is_empty() { None } else { Some(path.to_string()) })
}

/// Linux: whichever of zenity (GTK) or kdialog (KDE) is installed, the desktop's own first.
#[cfg(not(windows))]
pub fn pick_folder(start: &str) -> Result<Option<String>, String> {
    let start_dir = if Path::new(start).is_dir() { format!("{}/", start.trim_end_matches('/')) } else { String::new() };
    let mut attempts: [(&str, Vec<String>); 2] = [
        ("zenity", vec!["--file-selection".into(), "--directory".into(), "--title=Choose a folder".into(), format!("--filename={start_dir}")]),
        ("kdialog", vec!["--getexistingdirectory".into(), if start_dir.is_empty() { ".".into() } else { start_dir.clone() }]),
    ];
    if std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|d| d.to_uppercase().contains("KDE")) {
        attempts.reverse();
    }
    for (program, args) in attempts {
        match Command::new(program).args(&args).stdin(Stdio::null()).stderr(Stdio::null()).output() {
            Ok(out) if out.status.success() => {
                let path = String::from_utf8_lossy(&out.stdout).trim().to_string();
                return Ok(if path.is_empty() { None } else { Some(path) });
            }
            // both programs exit with 1 when the dialog is cancelled
            Ok(out) if out.status.code() == Some(1) => return Ok(None),
            Ok(_) => return Err(format!("{program} could not open the folder dialog - type the path instead.")),
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(format!("could not run {program}: {e}")),
        }
    }
    Err("No folder dialog found. Install zenity (sudo pacman -S zenity) or type the path instead.".into())
}
