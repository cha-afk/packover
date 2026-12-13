use crate::{app_dir, current_account, replace, subdirs};
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::{self, BufRead, BufReader},
    path::{Path, PathBuf},
};

pub const CODEX: &str = "codex";

pub struct Missing {
    pub title: String,
    pub folder: String,
    pub last: u64,
    pub note: Option<&'static str>,
    pub chat: Option<(PathBuf, String)>,
    file_name: String,
    record: Value,
}

pub fn find(h: &Path) -> io::Result<Vec<Missing>> {
    let store = app_dir(h).join("claude-code-sessions");
    let here = sidebar_dir(h)?;
    let mut chats = chat_files(&h.join(".claude/projects"))?;

    for (_, record) in records(&here)? {
        forget(&mut chats, &record);
    }
    let mut found = Vec::new();

    let mut others = Vec::new();
    for dir in subdirs(&store).iter().flat_map(|a| subdirs(a)).filter(|d| *d != here) {
        others.extend(records(&dir)?);
    }
    others.sort_by_key(|(_, r)| std::cmp::Reverse(r["lastActivityAt"].as_u64()));
    for (file_name, record) in others {
        let has_chat = record["cliSessionId"].as_str().is_some_and(|id| chats.contains_key(id));
        forget(&mut chats, &record);
        if has_chat && record["isArchived"] != true && !here.join(&file_name).exists() {
            found.push(Missing {
                title: record["title"].as_str().unwrap_or("Untitled chat").into(),
                folder: record["cwd"].as_str().unwrap_or_default().into(),
                last: record["lastActivityAt"].as_u64().unwrap_or(0),
                note: None,
                chat: None,
                file_name,
                record,
            });
        }
    }

    let mut older = HashSet::new();
    let start = found.len();
    for (id, path) in chats {
        if let Some(m) = read_chat(&id, &path, &mut older)? {
            found.push(m);
        }
    }
    for m in &mut found[start..] {
        if older.contains(m.record["cliSessionId"].as_str().unwrap_or_default()) {
            m.note = Some("older version");
        }
    }
    found.retain(|m| !here.join(&m.file_name).exists());
    found.sort_by_key(|m| std::cmp::Reverse(m.last));
    Ok(found)
}

pub fn restore(h: &Path, chats: &[Missing]) -> io::Result<String> {
    let here = sidebar_dir(h)?;
    let mut done = 0;
    for m in chats {
        let dst = here.join(&m.file_name);
        if dst.exists() {
            continue;
        }
        if let Some((path, text)) = m.chat.as_ref().filter(|(path, _)| !path.exists()) {
            write_private(path, text.as_bytes())?;
        }
        write_private(&dst, &serde_json::to_vec(&m.record)?)?;
        done += 1;
    }
    let s = if done == 1 { "" } else { "s" };
    let (did, then) = if chats.iter().any(|m| m.chat.is_some()) {
        ("added", ". Claude asks if you trust each one before it continues")
    } else {
        ("restored", "")
    };
    Ok(format!("{done} chat{s} {did}\nQuit Claude completely and open it again to see them{then}"))
}

fn write_private(dst: &Path, bytes: &[u8]) -> io::Result<()> {
    replace(dst, |tmp| {
        fs::write(tmp, bytes)?;
        #[cfg(unix)]
        fs::set_permissions(tmp, std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
        Ok(())
    })
}

pub fn record(id: &str, folder: &str, title: String, first: u64, last: u64, from_codex: bool) -> Missing {
    let mut record = json!({
        "recordKind": "ccd", "sessionId": format!("local_{id}"), "cliSessionId": id,
        "cwd": folder, "originCwd": folder, "title": title,
        "createdAt": first, "lastActivityAt": last, "isArchived": false,
    });
    if from_codex {
        record["importedFrom"] = CODEX.into();
    }
    Missing { title, folder: folder.into(), last, note: None, chat: None, file_name: format!("local_{id}.json"), record }
}

pub fn sidebar_dir(h: &Path) -> io::Result<PathBuf> {
    let app = app_dir(h);
    let (acct, org) = current_account(&app)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "Open Claude and sign in first"))?;
    Ok(app.join("claude-code-sessions").join(acct).join(org))
}

pub fn chat_files(projects: &Path) -> io::Result<HashMap<String, PathBuf>> {
    let mut out = HashMap::new();
    for dir in subdirs(projects) {
        for e in fs::read_dir(dir)? {
            let p = e?.path();
            if p.extension().is_some_and(|x| x == "jsonl") {
                out.insert(p.file_stem().unwrap_or_default().to_string_lossy().into_owned(), p);
            }
        }
    }
    Ok(out)
}

fn records(dir: &Path) -> io::Result<Vec<(String, Value)>> {
    let entries = match fs::read_dir(dir) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(vec![]),
        r => r?,
    };
    let mut out = Vec::new();
    for e in entries {
        let e = e?;
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with("local_") && name.ends_with(".json") {
            if let Ok(v) = serde_json::from_slice(&fs::read(e.path())?) {
                out.push((name, v));
            }
        }
    }
    Ok(out)
}

fn forget(chats: &mut HashMap<String, PathBuf>, record: &Value) {
    for (k, v) in record.as_object().into_iter().flatten() {
        if k.to_ascii_lowercase().contains("clisessionid") {
            for id in v.as_array().map_or(std::slice::from_ref(v), Vec::as_slice) {
                chats.remove(id.as_str().unwrap_or_default());
            }
        }
    }
}

fn read_chat(id: &str, path: &Path, older: &mut HashSet<String>) -> io::Result<Option<Missing>> {
    let project = path.parent().and_then(Path::file_name).unwrap_or_default().to_string_lossy().into_owned();
    let (mut title, mut first_words, mut cwd) = (None, None, None::<String>);
    let (mut first, mut last, mut answered, mut note) = (None, 0, false, None);
    let mut from_codex = false;
    for line in BufReader::new(fs::File::open(path)?).split(b'\n') {
        let Ok(v) = serde_json::from_slice::<Value>(&line?) else { continue };
        if v["isSidechain"] == true {
            continue;
        }
        if let Some(t) = v["timestamp"].as_str().and_then(millis) {
            first.get_or_insert(t);
            last = last.max(t);
        }
        if let Some(c) = v["cwd"].as_str() {
            if cwd.is_none() || encoded(c) == project && cwd.as_deref().is_some_and(|old| encoded(old) != project) {
                cwd = Some(c.into());
            }
        }
        match v["entrypoint"].as_str() {
            Some(e) if e.starts_with("sdk") => return Ok(None),
            Some(CODEX) => from_codex = true,
            Some("cli") => note = Some("from the terminal"),
            _ => {}
        }
        match v["type"].as_str() {
            Some("custom-title") => title = v["customTitle"].as_str().map(str::to_owned),
            Some("assistant") => answered = true,
            Some("user") if first_words.is_none() && v["isMeta"] != true => first_words = words(&v["message"]["content"]),
            Some("derived-from") => older.extend(
                v["sessions"].as_array().into_iter().flatten().filter_map(|s| s["id"].as_str()).filter(|s| *s != id).map(str::to_owned),
            ),
            _ => {}
        }
    }
    let (Some(folder), true) = (cwd, answered) else { return Ok(None) };
    let title = title.or(first_words).unwrap_or_else(|| "Untitled chat".into());
    Ok(Some(Missing { note, ..record(id, &folder, title, first.unwrap_or(last), last, from_codex) }))
}

pub fn words(content: &Value) -> Option<String> {
    let text = content.as_str().or_else(|| content.as_array()?.iter().find_map(|b| b["text"].as_str()))?;
    let line = text.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with('<'))?;
    let Some((end, _)) = line.char_indices().nth(60) else { return Some(line.into()) };
    let whole_words = line[..end].rsplit_once(' ').map_or(&line[..end], |(kept, _)| kept);
    Some(format!("{whole_words}…"))
}

pub fn encoded(cwd: &str) -> String {
    cwd.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect()
}

pub fn millis(iso: &str) -> Option<u64> {
    let n = |r: std::ops::Range<usize>| iso.get(r)?.parse::<i64>().ok();
    let (y, m, d) = (n(0..4)?, n(5..7)?, n(8..10)?);
    let y = if m <= 2 { y - 1 } else { y };
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let days = y * 365 + y / 4 - y / 100 + y / 400 + doy - 719468;
    let secs = days * 86400 + n(11..13)? * 3600 + n(14..16)? * 60 + n(17..19)?;
    u64::try_from(secs * 1000 + n(20..23).unwrap_or(0)).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn millis_matches_known_times() {
        assert_eq!(millis("1970-01-01T00:00:00.000Z"), Some(0));
        assert_eq!(millis("2024-02-29T12:34:56.789Z"), Some(1_709_210_096_789));
        assert_eq!(millis("2026-01-01T00:00:00Z"), Some(1_767_225_600_000));
        assert_eq!(millis("nonsense"), None);
    }

    #[test]
    fn long_titles_end_at_a_word() {
        let title = |t: &str| words(&json!(t)).unwrap();
        assert_eq!(title("Fix the login page"), "Fix the login page");
        assert_eq!(title("Why does search return nothing for two-word queries? It works"), "Why does search return nothing for two-word queries? It…");
        assert_eq!(title(&"ü".repeat(70)), "ü".repeat(60) + "…");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn finds_and_restores_only_missing_chats() {
        let h = std::env::temp_dir().join(format!("packover-find-{}", std::process::id()));
        let app = app_dir(&h);
        let put = |p: PathBuf, text: String| {
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, text).unwrap();
        };
        let chat = |id: &str, entry: &str, extra: Value| {
            let lines = [
                json!({"type": "user", "cwd": "/w/x", "entrypoint": entry, "timestamp": "2026-01-01T00:00:00.000Z",
                       "message": {"content": "<note>\nFix the login page"}}),
                json!({"type": "assistant", "cwd": "/w/x/sub", "timestamp": "2026-01-02T00:00:00.000Z"}),
                extra,
            ];
            let text = lines.map(|l| l.to_string()).join("\n") + "\n{\"cut off";
            put(h.join(format!(".claude/projects/-w-x/{id}.jsonl")), text);
        };
        let record = |acct: &str, id: &str, extra: &str| {
            let p = app.join(format!("claude-code-sessions/{acct}/O{acct}/local_{id}.json"));
            put(p, format!(r#"{{"sessionId":"local_{id}","cliSessionId":"{id}","title":"T {id}"{extra}}}"#));
        };
        put(app.join("config.json"), r#"{"lastKnownAccountUuid":"B","lastActiveOrgUuid":"OB"}"#.into());
        for id in ["shown", "shown-v1", "other", "archived"] {
            chat(id, "claude-desktop", json!({}));
        }
        record("B", "shown", r#","priorCliSessionIds":["shown-v1"]"#);
        record("A", "shown", "");
        record("A", "other", r#","model":"kept""#);
        record("A", "archived", r#","isArchived":true"#);
        record("A", "chat-deleted", "");
        chat("lost", "claude-desktop", json!({"type": "derived-from", "sessions": [{"id": "lost-v1"}, {"id": "lost"}]}));
        chat("lost-v1", "claude-desktop", json!({}));
        chat("term", "cli", json!({"type": "custom-title", "customTitle": "From shell"}));
        chat("script", "sdk-cli", json!({}));
        put(h.join(".claude/projects/-w-x/empty.jsonl"), r#"{"type":"user","cwd":"/w/x"}"#.into());

        let found = find(&h).unwrap();
        let mut got: Vec<_> = found.iter().map(|m| (m.file_name.as_str(), m.title.as_str(), m.note)).collect();
        got.sort();
        assert_eq!(got, [
            ("local_lost-v1.json", "Fix the login page", Some("older version")),
            ("local_lost.json", "Fix the login page", None),
            ("local_other.json", "T other", None),
            ("local_term.json", "From shell", Some("from the terminal")),
        ]);

        restore(&h, &found).unwrap();
        let read = |id: &str| -> Value {
            let p = app.join(format!("claude-code-sessions/B/OB/local_{id}.json"));
            serde_json::from_slice(&fs::read(p).unwrap()).unwrap()
        };
        assert_eq!(read("other")["model"], "kept");
        assert_eq!(read("lost")["cwd"], "/w/x");
        assert_eq!(read("lost")["lastActivityAt"], 1_767_312_000_000u64);
        assert!(find(&h).unwrap().is_empty());
        fs::remove_dir_all(h).unwrap();
    }
}
