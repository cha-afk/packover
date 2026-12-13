use crate::{
    find::{chat_files, encoded, millis, record, sidebar_dir, words, Missing, CODEX},
    subdirs,
};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, HashMap},
    env, fs,
    io::{self, BufRead, BufReader},
    path::{Path, PathBuf},
};

#[derive(Default)]
struct Chat {
    meta: Value,
    turns: Vec<Turn>,
    cut: bool,
}

struct Turn {
    user: bool,
    text: String,
    time: String,
}

pub fn find(h: &Path) -> io::Result<Vec<Missing>> {
    let here = sidebar_dir(h)?;
    let projects = h.join(".claude/projects");
    let in_claude = chat_files(&projects)?;
    let codex = env::var_os("CODEX_HOME").map(PathBuf::from).unwrap_or_else(|| h.join(".codex"));
    let files = chats_on_disk(&codex.join("sessions"))?;
    let names = names(&codex.join("session_index.jsonl"))?;

    let mut found = HashMap::new();
    for path in files.values() {
        let chat = read(path, u64::MAX, &files, 0)?;
        let Some(id) = chat.meta["id"].as_str().filter(|id| is_uuid(id)) else { continue };
        if in_claude.contains_key(id) || here.join(format!("local_{id}.json")).exists() {
            continue;
        }
        if let Some(m) = convert(id, &chat, names.get(id), &projects) {
            found.insert(id.to_owned(), m);
        }
    }
    let mut found: Vec<_> = found.into_values().collect();
    found.sort_by_key(|m| std::cmp::Reverse(m.last));
    Ok(found)
}

fn chats_on_disk(sessions: &Path) -> io::Result<BTreeMap<String, PathBuf>> {
    let mut out = BTreeMap::new();
    let mut dirs = vec![sessions.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        dirs.extend(subdirs(&dir));
        let entries = match fs::read_dir(&dir) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            r => r?,
        };
        for e in entries {
            let p = e?.path();
            let name = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
            if name.starts_with("rollout-") && name.ends_with(".jsonl") {
                out.insert(name, p);
            }
        }
    }
    Ok(out)
}

fn names(index: &Path) -> io::Result<HashMap<String, String>> {
    let text = match fs::read_to_string(index) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(HashMap::new()),
        r => r?,
    };
    let entries = text.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok());
    Ok(entries.filter_map(|v| Some((v["id"].as_str()?.into(), v["thread_name"].as_str()?.into()))).collect())
}

fn read(path: &Path, before: u64, files: &BTreeMap<String, PathBuf>, depth: u8) -> io::Result<Chat> {
    let mut chat = Chat::default();
    for line in BufReader::new(fs::File::open(path)?).split(b'\n') {
        let line = String::from_utf8(line?).unwrap_or_default();
        let wanted = ["session_meta", "user_message", "agent_message", "item_completed", "thread_rolled_back"];
        if !wanted.iter().any(|w| line.contains(w)) {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
        if v["ordinal"].as_u64().is_some_and(|n| n >= before) {
            break;
        }
        let p = &v["payload"];
        if v["type"] == "session_meta" && chat.meta.is_null() {
            chat.meta = p.clone();
            if let Some(base) = p["history_base"]["thread_id"].as_str() {
                let end = format!("-{base}.jsonl");
                match files.iter().find(|(name, _)| name.ends_with(&end)) {
                    Some((_, older)) if depth < 50 => {
                        let until = p["history_base"]["end_ordinal_exclusive"].as_u64().unwrap_or(0);
                        let older = read(older, until, files, depth + 1)?;
                        chat.turns = older.turns;
                        chat.cut = older.cut;
                    }
                    _ => chat.cut = true,
                }
            }
        }
        if v["type"] != "event_msg" {
            continue;
        }
        let (user, text) = match (p["type"].as_str(), p["item"]["type"].as_str()) {
            (Some("user_message"), _) => (true, p["message"].as_str().unwrap_or_default().to_owned()),
            (Some("agent_message"), _) => (false, p["message"].as_str().unwrap_or_default().to_owned()),
            (Some("item_completed"), Some("UserMessage")) => (true, joined(&p["item"]["content"])),
            (Some("item_completed"), Some("AgentMessage")) => (false, joined(&p["item"]["content"])),
            (Some("thread_rolled_back"), _) => {
                for _ in 0..p["num_turns"].as_u64().unwrap_or(0) {
                    let Some(i) = chat.turns.iter().rposition(|t| t.user) else { break };
                    chat.turns.truncate(i);
                }
                continue;
            }
            _ => continue,
        };
        let text = match text.split_once("## My request for Codex:") {
            Some((_, typed)) if user => typed.trim(),
            _ => text.trim(),
        };
        if user || !text.is_empty() {
            let text = if text.is_empty() { "[image]" } else { text }.to_owned();
            chat.turns.push(Turn { user, text, time: v["timestamp"].as_str().unwrap_or_default().into() });
        }
    }
    Ok(chat)
}

fn joined(content: &Value) -> String {
    let parts = content.as_array().into_iter().flatten().filter_map(|c| c["text"].as_str());
    parts.collect::<Vec<_>>().join("\n")
}

fn convert(id: &str, chat: &Chat, name: Option<&String>, projects: &Path) -> Option<Missing> {
    let source = &chat.meta["source"];
    let typed_by_a_person = source.is_null() || source == "cli" || source == "vscode" || source["custom"].is_string();
    if !typed_by_a_person || chat.meta["parent_thread_id"].is_string() || !chat.turns.iter().any(|t| !t.user) {
        return None;
    }
    let cwd = chat.meta["cwd"].as_str()?;
    let first_words = || chat.turns.iter().filter(|t| t.user && !t.text.starts_with('/')).find_map(|t| words(&json!(t.text)));
    let title = name.cloned().or_else(first_words).unwrap_or_else(|| "Untitled chat".into());

    let mut lines = vec![json!({"type": "custom-title", "customTitle": title, "sessionId": id})];
    let mut parent = Value::Null;
    for (i, t) in chat.turns.iter().enumerate() {
        let uuid = format!("{}{i:012x}", &id[..24]);
        let message = if t.user {
            json!({"role": "user", "content": t.text})
        } else {
            json!({
                "id": format!("msg_{}", uuid.replace('-', "")), "type": "message", "role": "assistant",
                "model": CODEX, "content": [{"type": "text", "text": t.text}],
                "stop_reason": "end_turn", "stop_sequence": null,
                "usage": {"input_tokens": 0, "output_tokens": 0},
            })
        };
        lines.push(json!({
            "parentUuid": parent, "isSidechain": false, "type": if t.user { "user" } else { "assistant" },
            "message": message, "uuid": uuid, "timestamp": t.time, "userType": "external",
            "entrypoint": CODEX, "cwd": cwd, "sessionId": id, "version": "2.0.0",
        }));
        parent = uuid.into();
    }
    let text: String = lines.iter().map(|l| format!("{l}\n")).collect();

    let times = || chat.turns.iter().filter_map(|t| millis(&t.time));
    let (first, last) = (times().min().unwrap_or(0), times().max().unwrap_or(0));
    let mut m = record(id, cwd, title, first, last, true);
    m.note = chat.cut.then_some("the beginning is missing");
    m.chat = Some((projects.join(encoded(cwd)).join(format!("{id}.jsonl")), text));
    Some(m)
}

fn is_uuid(id: &str) -> bool {
    id.len() == 36 && id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use crate::{app_dir, find::restore};

    #[test]
    fn brings_codex_chats_into_claude() {
        let h = env::temp_dir().join(format!("packover-codex-{}", std::process::id()));
        let app = app_dir(&h);
        let put = |p: PathBuf, text: String| {
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, text).unwrap();
        };
        let id = |n: u8| format!("019dcb6d-cd7a-7571-9f84-0000000000{n:02}");
        let line = |n: u64, kind: &str, payload: Value| {
            json!({"timestamp": format!("2026-04-26T20:14:{n:02}.000Z"), "ordinal": n, "type": kind, "payload": payload})
        };
        let meta = |n: u8, extra: Value| {
            let mut m = json!({"id": id(n), "cwd": "/w/x", "originator": "codex-tui", "cli_version": "0.121.0", "source": "cli"});
            m.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            line(0, "session_meta", m)
        };
        let user = |n, t: &str| line(n, "event_msg", json!({"type": "user_message", "message": t, "images": [], "local_images": []}));
        let agent = |n, t: &str| line(n, "event_msg", json!({"type": "agent_message", "message": t, "phase": "final_answer"}));
        let item = |n, kind: &str, part: &str, t: &str| {
            line(n, "event_msg", json!({"type": "item_completed", "item": {"type": kind, "id": "i", "content": [{"type": part, "text": t}]}}))
        };
        let codex = |n: u8, lines: &[Value]| {
            let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
            put(h.join(format!(".codex/sessions/2026/04/26/rollout-2026-04-26T14-14-{n:02}-{}.jsonl", id(n))), text + "{\"cut off");
        };
        put(app.join("config.json"), r#"{"lastKnownAccountUuid":"B","lastActiveOrgUuid":"OB"}"#.into());

        codex(1, &[
            meta(1, json!({})),
            line(1, "response_item", json!({"type": "message", "role": "user", "content": [{"type": "input_text", "text": "<environment_context> user_message"}]})),
            user(2, "# Context from my IDE setup:\nfiles\n## My request for Codex:\nFix the login page"),
            agent(3, "Looking"),
            line(4, "response_item", json!({"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "agent_message Looking"}]})),
            user(5, "wrong turn"),
            agent(6, "undone"),
            line(7, "event_msg", json!({"type": "thread_rolled_back", "num_turns": 1})),
            user(8, ""),
            agent(9, "Done"),
        ]);
        codex(2, &[meta(2, json!({"source": {"subagent": "review"}})), user(1, "x"), agent(2, "y")]);
        codex(3, &[meta(3, json!({"source": "exec"})), user(1, "x"), agent(2, "y")]);
        codex(4, &[meta(4, json!({"parent_thread_id": id(1)})), user(1, "x"), agent(2, "y")]);
        codex(5, &[meta(5, json!({})), user(1, "never answered")]);
        codex(6, &[
            meta(6, json!({"history_mode": "paginated", "history_base": {"thread_id": id(1), "end_ordinal_exclusive": 5}})),
            item(20, "UserMessage", "text", "Now the sign-up page"),
            item(21, "AgentMessage", "Text", "Sure"),
        ]);
        codex(7, &[meta(7, json!({"history_base": {"thread_id": id(99), "end_ordinal_exclusive": 5}})), user(1, "/resume"), user(2, "a"), agent(3, "b")]);
        codex(8, &[meta(8, json!({"id": "../../evil"})), user(1, "a"), agent(2, "b")]);
        let name = |t: &str| json!({"id": id(6), "thread_name": t, "updated_at": "x"}).to_string();
        put(h.join(".codex/session_index.jsonl"), name("Old name") + "\n" + &name("Sign-up work"));

        let found = find(&h).unwrap();
        let mut got: Vec<_> = found.iter().map(|m| (m.title.as_str(), m.note)).collect();
        got.sort();
        assert_eq!(got, [("Fix the login page", None), ("Sign-up work", None), ("a", Some("the beginning is missing"))]);

        restore(&h, &found).unwrap();
        let read_back = |n: u8| -> Vec<Value> {
            let text = fs::read_to_string(h.join(format!(".claude/projects/-w-x/{}.jsonl", id(n)))).unwrap();
            text.lines().map(|l| serde_json::from_str(l).unwrap()).collect()
        };
        let said = |n: u8| -> Vec<String> {
            let text = |m: &Value| m["content"].as_str().or(m["content"][0]["text"].as_str()).unwrap().to_owned();
            read_back(n)[1..].iter().map(|l| text(&l["message"])).collect()
        };
        assert_eq!(said(1), ["Fix the login page", "Looking", "[image]", "Done"]);
        assert_eq!(said(6), ["Fix the login page", "Looking", "Now the sign-up page", "Sure"]);
        let lines = read_back(1);
        assert_eq!(lines[1]["parentUuid"], Value::Null);
        assert!(lines[1..].windows(2).all(|w| w[1]["parentUuid"] == w[0]["uuid"]));

        let saved = app.join(format!("claude-code-sessions/B/OB/local_{}.json", id(1)));
        let is_marked = || {
            let r: Value = serde_json::from_slice(&fs::read(&saved).unwrap()).unwrap();
            r["importedFrom"] == CODEX && r.get("resumeConfirmed").is_none()
        };
        assert!(is_marked());
        assert!(find(&h).unwrap().is_empty());

        fs::remove_file(&saved).unwrap();
        let lost = crate::find::find(&h).unwrap();
        assert_eq!(lost.len(), 1);
        assert_eq!(lost[0].title, "Fix the login page");
        restore(&h, &lost).unwrap();
        assert!(is_marked());
        fs::remove_dir_all(h).unwrap();
    }
}
