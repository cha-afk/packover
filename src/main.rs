#![windows_subsystem = "windows"]
mod codex;
mod find;
mod ui;

use serde_json::{json, Map, Value};
use std::{
    env, fs, io,
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::SystemTime,
};

static COPIED: AtomicU64 = AtomicU64::new(0);

const SKIP_IN_DOT_CLAUDE: &[&str] = &[
    ".credentials.json", "sessions", "session-env", "shell-snapshots", "telemetry", "cache", "statsig", "ide",
];
const APP_ITEMS: &[&str] = &[
    "claude-code-sessions", "local-agent-mode-sessions", "scratch-workspaces", "claude_desktop_config.json",
];
const ACCOUNT_KEYS: &[&str] = &["oauthAccount", "userID"];
const PLUGIN_LISTS: &[&str] = &["installed_plugins.json", "known_marketplaces.json"];
const PLUGIN_SETTINGS: &str = "plugin-settings.json";
const PLUGIN_KEYS: &[&str] = &["enabledPlugins", "extraKnownMarketplaces"];

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let h = home();
    let result = match args.first().map(String::as_str) {
        None => {
            #[cfg(windows)]
            std::panic::set_hook(Box::new(|p| {
                if std::thread::current().name() == Some("main") {
                    alert(&p.to_string());
                }
            }));
            let opened = ui::run(h);
            #[cfg(windows)]
            if let Err(e) = &opened {
                alert(e);
            }
            opened.map(|_| String::new()).map_err(io::Error::other)
        }
        Some("backup") => backup(&h),
        Some("import") => import(&h, args.get(1).map(PathBuf::from), false),
        _ => {
            eprintln!("usage: packover backup | import [backup-folder]");
            std::process::exit(2);
        }
    };
    match result {
        Ok(summary) => println!("{summary}"),
        Err(e) => {
            eprintln!("FAILED: {e}");
            std::process::exit(1);
        }
    }
}

// The Windows app has no console, so without this a failed start shows nothing at all.
#[cfg(windows)]
fn alert(error: &str) {
    #[link(name = "user32")]
    extern "system" {
        fn MessageBoxW(window: *mut std::ffi::c_void, text: *const u16, title: *const u16, style: u32) -> i32;
    }
    const MB_ICONERROR: u32 = 0x10;
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let (text, title) = (wide(&format!("Packover could not open.\n\n{error}")), wide("Packover"));
    unsafe { MessageBoxW(std::ptr::null_mut(), text.as_ptr(), title.as_ptr(), MB_ICONERROR) };
}

fn home() -> PathBuf {
    env::var_os("HOME")
        .or_else(|| env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .expect("cannot find your home folder")
}

fn app_dir(h: &Path) -> PathBuf {
    if cfg!(target_os = "macos") {
        h.join("Library/Application Support/Claude")
    } else if cfg!(windows) {
        let dir = |var, usual| env::var_os(var).map(PathBuf::from).unwrap_or_else(|| h.join(usual));
        let (roaming, local) = (dir("APPDATA", "AppData/Roaming"), dir("LOCALAPPDATA", "AppData/Local"));
        windows_app_dir(&roaming, &local).unwrap_or_else(|| roaming.join("Claude"))
    } else {
        env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).unwrap_or_else(|| h.join(".config")).join("Claude")
    }
}

/// Claude for Windows has kept its data in three places. The one in use has the newest config.json.
fn windows_app_dir(roaming: &Path, local: &Path) -> Option<PathBuf> {
    let claude_in = |dir: &str| {
        let is_claude = |p: &PathBuf| p.file_name().is_some_and(|n| n.to_string_lossy().to_lowercase().starts_with("claude_"));
        subdirs(&local.join(dir)).into_iter().filter(is_claude)
    };
    [roaming.join("Claude")]
        .into_iter()
        .chain(claude_in("Claude-Data"))
        .chain(claude_in("Packages").map(|p| p.join("LocalCache/Roaming/Claude")))
        .filter_map(|d| Some((fs::metadata(d.join("config.json")).ok()?.modified().ok()?, d)))
        .max()
        .map(|(_, d)| d)
}

fn backups_root(h: &Path) -> PathBuf {
    let desktop = h.join("Desktop");
    if desktop.is_dir() { desktop } else { h.to_path_buf() }.join("Claude-Backups")
}

fn backup(h: &Path) -> io::Result<String> {
    pack(h, "", |c, dest| {
        c.tree(&h.join(".claude"), &dest.join(".claude"), SKIP_IN_DOT_CLAUDE);
        c.tree(&h.join(".claude.json"), &dest.join(".claude.json"), &[]);
        let app = app_dir(h);
        for item in APP_ITEMS {
            c.tree(&app.join(item), &dest.join("app").join(item), &[]);
        }
        Ok(())
    })
}

fn backup_skills(h: &Path) -> io::Result<String> {
    let claude = h.join(".claude");
    pack(h, "_skills-plugins", |c, dest| {
        for item in ["skills", "plugins"] {
            c.tree(&claude.join(item), &dest.join(".claude").join(item), &[]);
        }
        for dir in marketplace_dirs(&claude)? {
            c.tree(&claude.join(&dir), &dest.join(".claude").join(&dir), &[]);
        }
        // Only the plugin part of the settings: the rest can hold API keys.
        let all = read_json(&claude.join("settings.json"))?.unwrap_or_default();
        let mut plugin_part = json!({});
        for key in PLUGIN_KEYS {
            if let Some(v) = all.get(*key) {
                plugin_part[*key] = v.clone();
            }
        }
        fs::create_dir_all(dest)?;
        fs::write(dest.join(PLUGIN_SETTINGS), serde_json::to_vec_pretty(&plugin_part)?)
    })
}

/// Marketplaces added from a folder can sit in `.claude`, next to "plugins".
fn marketplace_dirs(claude: &Path) -> io::Result<Vec<PathBuf>> {
    let known = read_json(&claude.join("plugins/known_marketplaces.json"))?.unwrap_or_default();
    let dirs = known.as_object().into_iter().flat_map(Map::values);
    let dirs = dirs.filter_map(|m| after_claude(m["installLocation"].as_str()?));
    Ok(dirs.filter(|d| d.components().all(|p| matches!(p, Component::Normal(_))) && !d.starts_with("plugins")).collect())
}

fn is_backup(p: &Path) -> bool {
    p.join(".claude").is_dir() || p.join("app").is_dir()
}

fn is_skills_only(backup: &Path) -> bool {
    backup.join(PLUGIN_SETTINGS).is_file()
}

fn pack(h: &Path, suffix: &str, fill: impl FnOnce(&mut Copier, &Path) -> io::Result<()>) -> io::Result<String> {
    let name = stamp(SystemTime::now()) + suffix;
    let done = backups_root(h).join(&name);
    let dest = backups_root(h).join(format!(".partial-{name}"));
    let mut c = Copier::default();
    fill(&mut c, &dest)?;
    if c.copied == 0 {
        let _ = fs::remove_dir_all(&dest);
        return Err(io::Error::other(format!("nothing was backed up. {}", c.report("backed up"))));
    }
    fs::rename(&dest, &done)?;
    Ok(format!("{}\nSaved to {}", c.report("backed up"), done.strip_prefix(h).unwrap_or(&done).display()))
}

fn import(h: &Path, from: Option<PathBuf>, skills_only: bool) -> io::Result<String> {
    let src = match from {
        Some(p) => p,
        None => latest_backup(&backups_root(h))?,
    };
    if !is_backup(&src) {
        return Err(io::Error::new(io::ErrorKind::NotFound, format!("{} is not a Claude backup", src.display())));
    }
    let mut c = Copier::default();
    let (from, to) = (src.join(".claude"), h.join(".claude"));
    let made_skills_only = is_skills_only(&src);
    let skills_only = skills_only || made_skills_only;
    if skills_only {
        c.tree(&from.join("skills"), &to.join("skills"), &[]);
        for dir in marketplace_dirs(&from)? {
            c.tree(&from.join(&dir), &to.join(&dir), &[]);
        }
    } else {
        c.tree(&from, &to, &[SKIP_IN_DOT_CLAUDE, &["plugins", "settings.json"]].concat());
    }
    c.tree(&from.join("plugins"), &to.join("plugins"), PLUGIN_LISTS);
    for list in PLUGIN_LISTS {
        merge_json_file(&from.join("plugins").join(list), &to.join("plugins").join(list), &[], |v| rehome(v, &to))?;
    }
    let settings = if made_skills_only { src.join(PLUGIN_SETTINGS) } else { from.join("settings.json") };
    let all = read_json(&settings)?.unwrap_or_default();
    let keys = all.as_object().into_iter().flat_map(Map::keys).map(String::as_str);
    let skip: Vec<_> = keys.filter(|k| skills_only && !PLUGIN_KEYS.contains(k)).collect();
    merge_json_file(&settings, &to.join("settings.json"), &skip, |v| {
        if let Some(m) = v.get_mut("extraKnownMarketplaces") {
            rehome(m, &to);
        }
    })?;
    let summary = |c: &Copier, next: &str| {
        let mut out = format!("{}\nUsed backup {}.", c.report("imported"), src.file_name().unwrap_or_default().to_string_lossy());
        if c.copied == 0 && c.failed.is_empty() {
            out += " It was imported before, or made on this computer. For files from another computer, \
                    copy its backup folder into Claude-Backups here first.";
        }
        out + "\n" + next
    };
    if skills_only {
        return Ok(summary(&c, "Only skills and plugins, no chats. Quit Claude completely and open it again."));
    }
    let app = app_dir(h);
    for item in APP_ITEMS.iter().filter(|i| !i.ends_with(".json")) {
        c.tree(&src.join("app").join(item), &app.join(item), &[]);
    }
    merge_json_file(&src.join(".claude.json"), &h.join(".claude.json"), ACCOUNT_KEYS, |_| {})?;
    // This folder may not exist on another computer, so Claude picks its own there.
    let skip = &["coworkUserFilesPath"];
    merge_json_file(&src.join("app/claude_desktop_config.json"), &app.join("claude_desktop_config.json"), skip, |_| {})?;

    let next = match current_account(&app) {
        Some((acct, org)) => {
            let target = app.join("claude-code-sessions").join(&acct).join(&org);
            for chats in subdirs(&src.join("app/claude-code-sessions")).iter().flat_map(|a| subdirs(a)) {
                c.tree(&chats, &target, &[]);
            }
            "Open Claude to see your chats. If it was already open, quit it completely first."
        }
        None => "Your chats are not in the sidebar yet: open Claude, sign in, then import again.",
    };
    Ok(summary(&c, next))
}

fn latest_backup(root: &Path) -> io::Result<PathBuf> {
    let none = || io::Error::new(io::ErrorKind::NotFound, "No backup found. Make one with Backup first");
    if let Err(e) = fs::read_dir(root) {
        return Err(if e.kind() == io::ErrorKind::NotFound { none() } else { e });
    }
    let finished = |p: &PathBuf| !p.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.'));
    subdirs(root).into_iter().filter(finished).filter(|p| is_backup(p)).max().ok_or_else(none)
}

fn subdirs(p: &Path) -> Vec<PathBuf> {
    fs::read_dir(p)
        .map(|rd| rd.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect())
        .unwrap_or_default()
}

fn current_account(app: &Path) -> Option<(String, String)> {
    let v: Value = serde_json::from_slice(&fs::read(app.join("config.json")).ok()?).ok()?;
    let get = |k: &str| v.get(k)?.as_str().map(str::to_owned);
    let acct = get("lastKnownAccountUuid")?;
    let skills = app.join("local-agent-mode-sessions/skills-plugin");
    if let Some(org) = get("lastActiveOrgUuid") {
        let known = skills.join(&org);
        return (!known.is_dir() || known.join(&acct).is_dir()).then_some((acct, org));
    }
    // Newer Claude builds no longer write lastActiveOrgUuid: use the org folder Claude made for this account.
    let newest = |dirs: Vec<PathBuf>| {
        dirs.into_iter()
            .filter_map(|p| Some((fs::metadata(&p).ok()?.modified().ok()?, p)))
            .max()
            .and_then(|(_, p)| Some(p.file_name()?.to_string_lossy().into_owned()))
    };
    let org = newest(subdirs(&skills).into_iter().filter(|o| o.join(&acct).is_dir()).collect())
        .or_else(|| newest(subdirs(&app.join("claude-code-sessions").join(&acct))))?;
    Some((acct, org))
}

fn email_of(h: &Path, acct: &str) -> Option<String> {
    let v: Value = serde_json::from_slice(&fs::read(h.join(".claude.json")).ok()?).ok()?;
    let o = v.get("oauthAccount")?;
    (o.get("accountUuid")?.as_str()? == acct).then(|| o.get("emailAddress")?.as_str().map(str::to_owned))?
}

fn read_json(path: &Path) -> io::Result<Option<Value>> {
    match fs::read(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        r => Ok(Some(serde_json::from_slice(&r?)?)),
    }
}

fn after_claude(path: &str) -> Option<PathBuf> {
    let (_, rest) = path.split_once("/.claude/").or_else(|| path.split_once("\\.claude\\"))?;
    let rest: PathBuf = rest.split(['/', '\\']).collect();
    (rest != Path::new("")).then_some(rest)
}

/// Points paths inside another computer's or user's `.claude` folder at this one.
fn rehome(v: &mut Value, claude: &Path) {
    match v {
        Value::String(s) => {
            if let Some(rest) = after_claude(s) {
                *s = claude.join(rest).to_string_lossy().into_owned();
            }
        }
        Value::Array(a) => a.iter_mut().for_each(|v| rehome(v, claude)),
        Value::Object(o) => o.values_mut().for_each(|v| rehome(v, claude)),
        _ => {}
    }
}

fn merge_json_file(src: &Path, dst: &Path, skip: &[&str], fix: impl FnOnce(&mut Value)) -> io::Result<()> {
    let Some(mut from) = read_json(src)? else { return Ok(()) };
    fix(&mut from);
    let mut cur = match fs::read(dst) {
        Ok(b) => {
            fs::copy(dst, dst.with_extension(format!("json.before-import-{}", stamp(SystemTime::now()))))?;
            serde_json::from_slice(&b)?
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Value::Object(Map::new()),
        Err(e) => return Err(e),
    };
    add_missing(&mut cur, &from, skip);
    let json = serde_json::to_vec_pretty(&cur)?;
    let perms_from = if dst.exists() { dst } else { src };
    replace(dst, |tmp| fs::copy(perms_from, tmp).and_then(|_| fs::write(tmp, &json)))
}

fn replace(dst: &Path, write: impl FnOnce(&Path) -> io::Result<()>) -> io::Result<()> {
    let dst = fs::canonicalize(dst).unwrap_or_else(|_| dst.to_path_buf());
    if let Some(dir) = dst.parent() {
        fs::create_dir_all(dir)?;
    }
    let mut tmp = dst.clone().into_os_string();
    tmp.push(".packover-tmp");
    let tmp = PathBuf::from(tmp);
    write(&tmp).and_then(|_| fs::rename(&tmp, &dst)).inspect_err(|_| {
        let _ = fs::remove_file(&tmp);
    })
}

fn add_missing(cur: &mut Value, from: &Value, skip: &[&str]) {
    let (Value::Object(c), Value::Object(f)) = (cur, from) else { return };
    for (k, v) in f {
        if skip.contains(&k.as_str()) {
            continue;
        }
        match c.get_mut(k) {
            Some(existing) => add_missing(existing, v, &[]),
            None => {
                c.insert(k.clone(), v.clone());
            }
        }
    }
}

#[derive(Default)]
struct Copier {
    copied: u64,
    failed: Vec<String>,
}

impl Copier {
    fn tree(&mut self, src: &Path, dst: &Path, skip_top: &[&str]) {
        let meta = match fs::symlink_metadata(src) {
            Ok(m) => m,
            Err(e) => {
                if e.kind() != io::ErrorKind::NotFound {
                    self.failed.push(format!("{}: {e}", src.display()));
                }
                return;
            }
        };
        let r = if meta.is_dir() {
            fs::create_dir_all(dst).and_then(|_| fs::read_dir(src)).map(|entries| {
                for e in entries.flatten() {
                    let name = e.file_name();
                    if name == ".DS_Store" || skip_top.iter().any(|s| name == *s) {
                        continue;
                    }
                    self.tree(&e.path(), &dst.join(&name), &[]);
                }
            })
        } else if meta.is_file() {
            self.file(src, dst, &meta)
        } else {
            link(src, dst)
        };
        if let Err(e) = r {
            self.failed.push(format!("{}: {e}", src.display()));
        }
    }

    fn file(&mut self, src: &Path, dst: &Path, meta: &fs::Metadata) -> io::Result<()> {
        let mtime = meta.modified()?;
        if fs::metadata(dst).and_then(|d| d.modified()).is_ok_and(|d| d >= mtime) {
            return Ok(());
        }
        replace(dst, |tmp| {
            fs::copy(src, tmp)?;
            let _ = fs::File::options().write(true).open(tmp).and_then(|f| f.set_modified(mtime));
            Ok(())
        })?;
        self.copied += 1;
        COPIED.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    fn report(&self, verb: &str) -> String {
        let mut out = match self.copied {
            0 if self.failed.is_empty() => "Everything was already up to date.".to_string(),
            n => format!("{n} files {verb}."),
        };
        if !self.failed.is_empty() {
            out += &format!("\n{} could not be copied:\n{}", self.failed.len(), self.failed.join("\n"));
        }
        out
    }
}

#[cfg(unix)]
fn link(src: &Path, dst: &Path) -> io::Result<()> {
    if fs::symlink_metadata(dst).is_ok() {
        return Ok(());
    }
    std::os::unix::fs::symlink(fs::read_link(src)?, dst)
}

#[cfg(not(unix))]
fn link(_: &Path, _: &Path) -> io::Result<()> {
    Ok(())
}

fn stamp(t: SystemTime) -> String {
    let s = t.duration_since(SystemTime::UNIX_EPOCH).unwrap().as_secs() as i64;
    let (days, rem) = (s.div_euclid(86400), s.rem_euclid(86400));
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}_{:02}-{:02}-{:02}", rem / 3600, rem % 3600 / 60, rem % 60)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn stamp_is_utc_date() {
        assert_eq!(stamp(SystemTime::UNIX_EPOCH), "1970-01-01_00-00-00");
        assert_eq!(stamp(SystemTime::UNIX_EPOCH + Duration::from_secs(1_709_210_096)), "2024-02-29_12-34-56");
    }

    #[test]
    fn merge_keeps_current_account_and_values() {
        let mut cur = json!({"oauthAccount": {"accountUuid": "B"}, "projects": {"/a": {"x": 1}}});
        let from = json!({"oauthAccount": {"accountUuid": "A", "extra": 1}, "userID": "A",
                          "projects": {"/a": {"x": 2, "y": 3}, "/b": {}}, "mcpServers": {"s": {}}});
        add_missing(&mut cur, &from, ACCOUNT_KEYS);
        assert_eq!(cur, json!({"oauthAccount": {"accountUuid": "B"},
            "projects": {"/a": {"x": 1, "y": 3}, "/b": {}}, "mcpServers": {"s": {}}}));
    }

    #[test]
    fn finds_the_claude_folder_in_use() {
        let root = env::temp_dir().join(format!("packover-appdir-{}", std::process::id()));
        let (roaming, local) = (root.join("Roaming"), root.join("Local"));
        assert_eq!(windows_app_dir(&roaming, &local), None);
        let places = [
            roaming.join("Claude"),
            local.join("Packages").join("Claude_x").join("LocalCache/Roaming/Claude"),
            local.join("Claude-Data").join("claude_x"),
        ];
        for (age, dir) in [30, 20, 10].into_iter().zip(&places) {
            fs::create_dir_all(dir).unwrap();
            let f = fs::File::create(dir.join("config.json")).unwrap();
            f.set_modified(SystemTime::now() - Duration::from_secs(age)).unwrap();
            assert_eq!(windows_app_dir(&roaming, &local).as_ref(), Some(dir));
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn skills_backup_moves_to_another_user() {
        let root = env::temp_dir().join(format!("packover-skills-{}", std::process::id()));
        let put = |p: PathBuf, text: &str| {
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, text).unwrap();
        };
        let read = |p: PathBuf| read_json(&p).unwrap().unwrap();
        let (a, b) = (root.join("a"), root.join("b"));
        let (ac, bc) = (a.join(".claude"), b.join(".claude"));
        put(ac.join("skills/s/SKILL.md"), "skill");
        put(ac.join("plugins/cache/p/plugin.json"), "{}");
        put(ac.join("my-market/m.json"), "{}");
        put(ac.join("projects/x/chat.jsonl"), "chat");
        put(ac.join("plugins/installed_plugins.json"),
            &json!({"plugins": {"p@m": [{"installPath": ac.join("plugins").join("cache").join("p")}]}}).to_string());
        put(ac.join("plugins/known_marketplaces.json"), &json!({
            "m": {"installLocation": ac.join("my-market")}, "all": {"installLocation": ac}}).to_string());
        put(ac.join("settings.json"), r#"{"env":{"KEY":"SECRET"},"enabledPlugins":{"p@m":true}}"#);
        put(bc.join("plugins/installed_plugins.json"), r#"{"plugins":{"own@x":[]}}"#);
        put(bc.join("settings.json"), r#"{"theme":"dark","enabledPlugins":{"own@x":true}}"#);

        backup_skills(&a).unwrap();
        let bak = latest_backup(&backups_root(&a)).unwrap();
        assert!(is_skills_only(&bak) && !bak.join(".claude/projects").exists() && !bak.join(".claude/settings.json").exists());
        assert!(!fs::read_to_string(bak.join(PLUGIN_SETTINGS)).unwrap().contains("SECRET"));

        fs::create_dir_all(backups_root(&a).join("zz not a backup")).unwrap();
        assert_eq!(latest_backup(&backups_root(&a)).unwrap(), bak);

        import(&b, Some(bak), false).unwrap();
        assert!(bc.join("skills/s/SKILL.md").exists() && bc.join("my-market/m.json").exists());
        let installed = read(bc.join("plugins/installed_plugins.json"));
        assert!(installed["plugins"]["own@x"].is_array());
        assert_eq!(installed["plugins"]["p@m"][0]["installPath"], json!(bc.join("plugins").join("cache").join("p")));
        assert_eq!(read(bc.join("plugins/known_marketplaces.json"))["m"]["installLocation"], json!(bc.join("my-market")));
        assert_eq!(read(bc.join("settings.json")), json!({"theme": "dark", "enabledPlugins": {"own@x": true, "p@m": true}}));

        // The same from a full backup: still no chats and no other settings.
        let (full, c) = (root.join("full"), root.join("c"));
        Copier::default().tree(&ac, &full.join(".claude"), &[]);
        import(&c, Some(full), true).unwrap();
        let cc = c.join(".claude");
        assert!(cc.join("skills/s/SKILL.md").exists() && cc.join("my-market/m.json").exists() && !cc.join("projects").exists());
        assert_eq!(read(cc.join("settings.json")), json!({"enabledPlugins": {"p@m": true}}));
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn backup_then_import_into_other_account() {
        use std::os::unix::fs::PermissionsExt;
        let root = env::temp_dir().join(format!("packover-test-{}", std::process::id()));
        let put = |p: PathBuf, text: &str| {
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, text).unwrap();
        };
        let h = root.join("home");
        let app = app_dir(&h);
        let sign_in = |acct: &str, org: &str| {
            let v = json!({"lastKnownAccountUuid": acct, "lastActiveOrgUuid": org, "oauth:tokenCache": "SECRET"});
            put(app.join("config.json"), &v.to_string());
        };
        put(app.join("claude-code-sessions/A/OA/local_1.json"), "chat");
        put(h.join(".claude/skills/s/SKILL.md"), "skill");
        put(h.join(".claude/.credentials.json"), "SECRET");
        put(h.join(".claude.json"), r#"{"oauthAccount":{"accountUuid":"A","emailAddress":"a@x"}}"#);
        fs::set_permissions(h.join(".claude.json"), fs::Permissions::from_mode(0o600)).unwrap();
        for (acct, org) in [("A", "OA"), ("B", "OB")] {
            fs::create_dir_all(app.join("local-agent-mode-sessions/skills-plugin").join(org).join(acct)).unwrap();
        }
        sign_in("A", "OA");
        assert_eq!(email_of(&h, "A").as_deref(), Some("a@x"));
        assert_eq!(email_of(&h, "B"), None);

        backup(&h).unwrap();
        let root_dir = backups_root(&h);
        let bak = latest_backup(&root_dir).unwrap();
        assert!(!bak.join(".claude/.credentials.json").exists() && !bak.join("app/config.json").exists());
        fs::create_dir_all(root_dir.join(".partial-9999")).unwrap();
        assert_eq!(latest_backup(&root_dir).unwrap(), bak);

        sign_in("A", "OB");
        import(&h, None, false).unwrap();
        assert!(!app.join("claude-code-sessions/A/OB").exists());

        sign_in("B", "OB");
        fs::write(h.join(".claude/skills/s/SKILL.md"), "newer").unwrap();
        import(&h, None, false).unwrap();
        assert_eq!(fs::read_to_string(app.join("claude-code-sessions/B/OB/local_1.json")).unwrap(), "chat");
        assert_eq!(fs::read_to_string(h.join(".claude/skills/s/SKILL.md")).unwrap(), "newer");

        // Newer Claude builds leave lastActiveOrgUuid out of config.json.
        fs::create_dir_all(app.join("local-agent-mode-sessions/skills-plugin/OC/C")).unwrap();
        put(app.join("config.json"), r#"{"lastKnownAccountUuid":"C"}"#);
        assert_eq!(current_account(&app), Some(("C".into(), "OC".into())));
        import(&h, None, false).unwrap();
        assert_eq!(fs::read_to_string(app.join("claude-code-sessions/C/OC/local_1.json")).unwrap(), "chat");
        for e in fs::read_dir(&h).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().starts_with(".claude.json")) {
            assert_eq!(e.metadata().unwrap().permissions().mode() & 0o777, 0o600, "{:?}", e.path());
        }
        fs::remove_dir_all(root).unwrap();
    }
}
