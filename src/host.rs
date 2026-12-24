//! Host mode: the browser started us. We speak its stdin/stdout protocol and start
//! each download as a separate background process, so it carries on by itself.

use crate::modes::Mode;
use crate::settings::{self, Settings};
use crate::{jobs, paths, shell, tools};
use serde_json::{json, Value};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Started by Yarn (Yile's add-on): it may list, open, reveal, cancel, retry and clear downloads, nothing else, and
/// "reveal" always uses Yile.
static FROM_YARN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// A download with more files than this is shown as one entry in the popups.
const MANY_FILES: usize = 100;

fn from_yarn() -> bool {
    FROM_YARN.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn run(yarn: bool) {
    FROM_YARN.store(yarn, std::sync::atomic::Ordering::Relaxed);
    let mut stdin = io::stdin().lock();
    let mut stdout = io::stdout().lock();
    loop {
        // Each message = 4-byte length (native byte order) + JSON bytes.
        let mut len_buf = [0u8; 4];
        if stdin.read_exact(&mut len_buf).is_err() {
            break; // Firefox closed the pipe
        }
        let len = u32::from_ne_bytes(len_buf) as usize;
        if len > 64 << 20 {
            break; // nothing the add-on sends comes near this: the line is out of step
        }
        let mut msg = vec![0u8; len];
        if stdin.read_exact(&mut msg).is_err() {
            break;
        }
        let reply = match serde_json::from_slice::<Value>(&msg) {
            Ok(v) if yarn && !matches!(v["type"].as_str(), Some("ping" | "jobs" | "open" | "reveal" | "kill" | "retry" | "clear")) => {
                json!({"ok": false, "error": "Yarn may only list, open, show, cancel, retry and clear downloads"})
            }
            Ok(v) => handle(&v),
            Err(e) => json!({"ok": false, "error": format!("bad message: {e}")}),
        };
        let bytes = serde_json::to_vec(&reply).unwrap_or_default();
        let _ = stdout.write_all(&(bytes.len() as u32).to_ne_bytes());
        let _ = stdout.write_all(&bytes);
        let _ = stdout.flush();
    }
}

fn handle(msg: &Value) -> Value {
    match msg["type"].as_str() {
        Some("ping") => json!({"ok": true, "version": env!("CARGO_PKG_VERSION")}),
        Some("download") => {
            let url = msg["url"].as_str().unwrap_or("");
            // "kind" is what the right-click menu asked for; missing = your settings as they are
            let Some(mode) = Mode::parse(msg["kind"].as_str().unwrap_or("")) else {
                return json!({"ok": false, "error": "unknown download kind"});
            };
            match jobs::start(url, mode, msg["items"].as_str().unwrap_or("")) {
                Err(e) => json!({"ok": false, "error": e}),
                Ok(started) => match spawn_runner(started.job.id) {
                    Ok(()) => json!({
                        "ok": true,
                        "id": started.job.id,
                        "dir": started.job.dir,
                        "kind": started.job.kind
                    }),
                    Err(e) => {
                        jobs::could_not_start(started.job.id, &e.to_string());
                        json!({"ok": false, "error": format!("could not start the download: {e}")})
                    }
                },
            }
        }
        // Recent jobs, newest last. `now` comes from the same clock as the job
        // timestamps, so the extension can tell "finished 3 seconds ago".
        Some("jobs") => {
            let mut all = jobs::list();
            let start = all.len().saturating_sub(30);
            for j in &mut all[start..] {
                // A whole channel: thousands of names would be more than the browser takes in one answer (1 MB), and
                // more than anyone wants as cards. The last file stands for all of them.
                if j.files.len() > MANY_FILES {
                    if j.note.is_empty() {
                        j.note = format!("{} files saved. This is the last one.", j.files.len());
                    }
                    j.files.clear();
                }
            }
            json!({"ok": true, "now": jobs::now(), "jobs": &all[start..]})
        }
        Some("kill") => match job_id(msg) {
            Some(id) => unit(jobs::cancel(id)),
            None => json!({"ok": false, "error": "missing job id"}),
        },
        Some("retry") => match job_id(msg).ok_or_else(|| "missing job id".to_string()).and_then(jobs::retry) {
            Err(e) => json!({"ok": false, "error": e}),
            Ok(started) => match spawn_runner(started.job.id) {
                Ok(()) => json!({"ok": true, "id": started.job.id}),
                Err(e) => {
                        jobs::could_not_start(started.job.id, &e.to_string());
                        json!({"ok": false, "error": format!("could not start the download: {e}")})
                    }
            },
        },
        Some("clear") => json!({"ok": true, "removed": jobs::clear_finished()}),
        Some("open") => shell_action(msg, "open", shell::open),
        Some("reveal") => shell_action(msg, "reveal", reveal),
        Some("status") => json!({
            "ok": true,
            "version": env!("CARGO_PKG_VERSION"),
            "build": if crate::DEV_BUILD { "dev" } else { "release" },
            "ytdlp": tools::ytdlp_version(),
            "settings_path": paths::settings_path().to_string_lossy(),
            "yile": crate::yile::find().map(|p| p.to_string_lossy().into_owned()),
            "use_yile": Settings::load().map(|s| s.general.use_yile).unwrap_or(false),
        }),
        Some("update_ytdlp") => match tools::update_ytdlp() {
            Ok(output) => json!({"ok": true, "output": output}),
            Err(e) => json!({"ok": false, "error": e}),
        },
        Some("get_settings") => match Settings::load() {
            Ok(s) => json!({
                "ok": true,
                "settings": s,
                "path": paths::settings_path().to_string_lossy(),
                "downloads": paths::default_download_dir(),
                "yile": crate::yile::find().map(|p| p.to_string_lossy().into_owned()),
            }),
            Err(e) => json!({"ok": false, "error": format!("settings.toml: {e}")}),
        },
        Some("save_settings") => {
            let incoming = &msg["settings"];
            // from_value would quietly fill in defaults for anything missing,
            // and a half-empty message must never overwrite real settings.
            if !incoming["general"].is_object() || !incoming["site"].is_array() {
                return json!({"ok": false, "error": "incomplete settings, nothing saved"});
            }
            match serde_json::from_value::<Settings>(incoming.clone()) {
                Err(e) => json!({"ok": false, "error": format!("bad settings: {e}")}),
                Ok(mut new) => {
                    keep_unsent_keys(incoming, &mut new);
                    unit(settings::save(&new))
                }
            }
        }
        Some("pick_folder") => match shell::pick_folder(&paths::expand_env(msg["start"].as_str().unwrap_or(""))) {
            Ok(path) => json!({"ok": true, "path": path}),
            Err(e) => json!({"ok": false, "error": e}),
        },
        _ => json!({"ok": false, "error": "unknown message type"}),
    }
}

/// Starts `reynard run <id>` detached, so the download carries on by itself.
fn spawn_runner(id: u32) -> io::Result<()> {
    let mut cmd = Command::new(std::env::current_exe()?);
    cmd.arg("run")
        .arg(id.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
        // Try to leave Firefox's job object so downloads survive the browser
        // closing. If Windows refuses, start without breaking away.
        cmd.creation_flags(DETACHED_PROCESS | CREATE_BREAKAWAY_FROM_JOB);
        if cmd.spawn().is_ok() {
            return Ok(());
        }
        cmd.creation_flags(DETACHED_PROCESS);
    }
    #[cfg(unix)]
    {
        // Own process group: signals aimed at Firefox's group don't reach the download.
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    cmd.spawn().map(shell::reap)
}

fn job_id(msg: &Value) -> Option<u32> {
    msg["id"].as_u64().map(|v| v as u32)
}

fn unit(r: Result<(), String>) -> Value {
    match r {
        Ok(()) => json!({"ok": true}),
        Err(e) => json!({"ok": false, "error": e}),
    }
}

/// A finished file of a job, from our own history: number `index` of its files, or the last one.
fn finished_file(id: u32, index: Option<usize>) -> Result<PathBuf, String> {
    let job = jobs::get(id).ok_or_else(|| format!("no job #{id}"))?;
    let file = match index {
        Some(i) if !job.files.is_empty() => job.files.get(i).cloned().unwrap_or_default(),
        _ => job.file.clone(),
    };
    if job.status != "done" || file.is_empty() {
        return Err("this download has no file".into());
    }
    let path = PathBuf::from(&file);
    if !path.exists() {
        return Err("the file is gone (moved or deleted)".into());
    }
    Ok(path)
}

/// "Folder": in Yile when that's switched on and Yile is installed, otherwise Explorer / the file manager.
fn reveal(path: &Path) -> io::Result<()> {
    let wanted = from_yarn() || Settings::load().map(|s| s.general.use_yile).unwrap_or(false);
    match crate::yile::find().filter(|_| wanted) {
        Some(yile) => shell::show_in_yile(&yile, path),
        None => shell::reveal(path),
    }
}

/// Open / reveal a finished download. Every attempt is written to data\reynard.log,
/// so "nothing happened" can be traced.
fn shell_action(msg: &Value, name: &str, action: fn(&Path) -> io::Result<()>) -> Value {
    let Some(id) = job_id(msg) else {
        return json!({"ok": false, "error": "missing job id"});
    };
    // "file": which of the job's files (one entry per file in the popup and in Yarn); none = the last one
    let index = msg["file"].as_u64().map(|i| i as usize);
    match finished_file(id, index) {
        Err(e) => {
            paths::log(&format!("{name} #{id}: {e}"));
            json!({"ok": false, "error": e})
        }
        Ok(path) => match action(&path) {
            Ok(()) => {
                paths::log(&format!("{name} #{id}: launched for {}", path.display()));
                json!({"ok": true})
            }
            Err(e) => {
                paths::log(&format!("{name} #{id}: failed for {}: {e}", path.display()));
                json!({"ok": false, "error": e.to_string()})
            }
        },
    }
}

/// A settings page from an older add-on doesn't send the newer keys, and "missing"
/// would otherwise read as "back to the default". Keep what settings.toml already says.
fn keep_unsent_keys(incoming: &Value, new: &mut Settings) {
    let Ok(current) = Settings::load() else { return };
    let general = &incoming["general"];
    if general.get("include_id").is_none() {
        new.general.include_id = current.general.include_id;
    }
    if general.get("rename_existing").is_none() {
        new.general.rename_existing = current.general.rename_existing;
    }
    if general.get("use_yile").is_none() {
        new.general.use_yile = current.general.use_yile;
    }
    if current.site.len() == new.site.len() {
        let sent = incoming["site"].as_array().cloned().unwrap_or_default();
        for (i, site) in new.site.iter_mut().enumerate() {
            if sent.get(i).is_some_and(|v| v.get("include_id").is_none()) {
                site.include_id = current.site[i].include_id;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// make-release names the add-on's zip after the manifest, so the two numbers go up together.
    #[test]
    fn the_add_on_has_the_same_version() {
        let manifest: serde_json::Value = serde_json::from_str(include_str!("../extension/manifest.json")).unwrap();
        assert_eq!(manifest["version"], env!("CARGO_PKG_VERSION"));
    }

    // None of these touch settings.toml or the job history: every message here is
    // answered (or refused) before anything is loaded or saved.

    #[test]
    fn ping_answers_with_the_version() {
        let r = handle(&json!({"type": "ping"}));
        assert_eq!(r["ok"], true);
        assert_eq!(r["version"], env!("CARGO_PKG_VERSION"));
    }

    #[test]
    fn retry_needs_a_job_id() {
        let r = handle(&json!({"type": "retry"}));
        assert_eq!(r["ok"], false);
        assert_eq!(r["error"], "missing job id");
    }

    #[test]
    fn unknown_or_missing_types_are_refused() {
        for msg in [json!({"type": "nope"}), json!({}), json!({"type": 7})] {
            let r = handle(&msg);
            assert_eq!(r["ok"], false);
            assert_eq!(r["error"], "unknown message type");
        }
    }

    #[test]
    fn download_refuses_an_unknown_kind() {
        let r = handle(&json!({"type": "download", "url": "https://x.test/v", "kind": "mp3"}));
        assert_eq!(r["ok"], false);
        assert_eq!(r["error"], "unknown download kind");
    }

    #[test]
    fn download_refuses_a_url_that_is_not_http() {
        for url in ["", "blob:https://x.test/abc", "file:///etc/passwd"] {
            let r = handle(&json!({"type": "download", "url": url, "kind": "video"}));
            assert_eq!(r["ok"], false, "{url}");
            assert_eq!(r["error"], "not an http(s) URL", "{url}");
        }
    }

    #[test]
    fn half_empty_settings_are_never_saved() {
        let expected = "incomplete settings, nothing saved";
        for settings in [json!(null), json!({}), json!({"general": {}}), json!({"site": []}), json!({"general": [], "site": []})] {
            let r = handle(&json!({"type": "save_settings", "settings": settings}));
            assert_eq!(r["ok"], false);
            assert_eq!(r["error"], expected);
        }
        let r = handle(&json!({"type": "save_settings"}));
        assert_eq!(r["error"], expected);
    }

    #[test]
    fn job_actions_need_a_job_id() {
        for t in ["kill", "open", "reveal"] {
            let r = handle(&json!({"type": t}));
            assert_eq!(r["ok"], false, "{t}");
            assert_eq!(r["error"], "missing job id", "{t}");
        }
    }

    #[test]
    fn job_id_reads_numbers_only() {
        assert_eq!(job_id(&json!({"id": 12})), Some(12));
        assert_eq!(job_id(&json!({"id": "12"})), None);
        assert_eq!(job_id(&json!({})), None);
    }

    #[test]
    fn unit_turns_a_result_into_a_reply() {
        assert_eq!(unit(Ok(())), json!({"ok": true}));
        assert_eq!(unit(Err("boom".into())), json!({"ok": false, "error": "boom"}));
    }
}
