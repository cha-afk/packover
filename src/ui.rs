use crate::codex;
use crate::find::{find, restore, Missing};
use crate::{
    app_dir, backup, backup_skills, backups_root, current_account, email_of, import, is_skills_only, latest_backup, COPIED,
};
use eframe::egui::{
    self, pos2, vec2, Align2, Button, Color32, FontData, FontDefinitions, FontFamily, FontId, Frame, Rect, RichText,
    ScrollArea, Sense, Stroke, UiBuilder,
};
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::{
        atomic::Ordering,
        mpsc::{self, Receiver, TryRecvError},
        Arc,
    },
    thread,
    time::{Duration, SystemTime},
};

type Job = fn(&Path) -> io::Result<String>;

struct Palette {
    page: Color32,
    raised: Color32,
    line: Color32,
    text: Color32,
    secondary: Color32,
    accent: Color32,
    on_accent: Color32,
    error: Color32,
}

const LIGHT: Palette = Palette {
    page: Color32::from_rgb(250, 250, 250),
    raised: Color32::from_rgb(255, 255, 255),
    line: Color32::from_rgb(214, 214, 216),
    text: Color32::from_rgb(23, 23, 23),
    secondary: Color32::from_rgb(82, 82, 82),
    accent: Color32::from_rgb(31, 107, 74),
    on_accent: Color32::WHITE,
    error: Color32::from_rgb(185, 28, 28),
};
const DARK: Palette = Palette {
    page: Color32::from_rgb(20, 20, 21),
    raised: Color32::from_rgb(35, 35, 37),
    line: Color32::from_rgb(62, 62, 66),
    text: Color32::from_rgb(237, 237, 237),
    secondary: Color32::from_rgb(161, 161, 166),
    accent: Color32::from_rgb(111, 196, 154),
    on_accent: Color32::from_rgb(12, 34, 24),
    error: Color32::from_rgb(242, 120, 120),
};

const STEPS: [(&str, &str, Option<(&str, &str, &str, Job)>); 3] = [
    (
        "Pack up this account",
        "Chats, skills, plugins and settings",
        Some(("Backup", "Backing up", "Backup failed", backup)),
    ),
    ("Switch account in Claude", "Sign in with the other account, then quit Claude", None),
    (
        "Unpack into the new account",
        "Adds your latest backup, deletes nothing",
        Some(("Import", "Importing", "Import failed", |h| import(h, None, false))),
    ),
];

pub fn run(h: PathBuf) -> Result<(), String> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([480.0, 620.0])
            .with_min_inner_size([440.0, 580.0])
            .with_icon(eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png")).expect("bundled icon")),
        ..Default::default()
    };
    let mut info = ("Checking…".to_string(), "Checking…".to_string());
    let mut info_rx = None;
    let mut refresh = true;
    let mut running: Option<(&str, &str, Receiver<io::Result<String>>)> = None;
    let mut result: Option<Result<String, (&str, String)>> = None;
    let mut fonts_set = false;
    let mut from_codex = false;
    let mut skills_only = [false; STEPS.len()];
    let mut finding: Option<Receiver<io::Result<Vec<Missing>>>> = None;
    let mut found: Vec<(Missing, bool)> = Vec::new();

    eframe::run_ui_native("Packover", options, move |ui, _| {
        if !std::mem::replace(&mut fonts_set, true) {
            ui.ctx().set_fonts(fonts());
        }
        if let Some((_, failed, rx)) = &running {
            let finished = match rx.try_recv() {
                Ok(r) => Some(r.map_err(|e| (*failed, e.to_string()))),
                Err(TryRecvError::Disconnected) => Some(Err((*failed, "It stopped unexpectedly. Please try again".into()))),
                Err(TryRecvError::Empty) => None,
            };
            if finished.is_some() {
                result = finished;
                running = None;
                refresh = true;
            }
        }
        let looked = match finding.as_ref().map(|rx| rx.try_recv()) {
            Some(Err(TryRecvError::Disconnected)) => Some(Err("It stopped unexpectedly. Please try again".to_string())),
            Some(Ok(r)) => Some(r.map_err(|e| e.to_string())),
            _ => None,
        };
        if let Some(r) = looked {
            finding = None;
            match r {
                Err(e) => result = Some(Err(("Couldn't look through the chats", e))),
                Ok(list) if list.is_empty() && from_codex => {
                    result = Some(Ok("No Codex chats to add\nNone on this computer, or they are all in Claude already".into()));
                }
                Ok(list) if list.is_empty() => {
                    result = Some(Ok("No missing chats\nEvery chat on this computer is already in your sidebar".into()));
                }
                Ok(list) => found = list.into_iter().map(|m| { let tick = m.note.is_none() && !from_codex; (m, tick) }).collect(),
            }
        }
        refresh |= ui.input(|i| i.events.contains(&egui::Event::WindowFocused(true)));
        if std::mem::take(&mut refresh) {
            info_rx = Some(spawn(ui.ctx(), &h, status));
        }
        if let Some(new) = info_rx.as_ref().and_then(|rx| rx.try_recv().ok()) {
            info = new;
        }

        let c = if ui.visuals().dark_mode { DARK } else { LIGHT };
        let frame = Frame::new().fill(c.page).inner_margin(24);
        let footer = Frame::new().fill(c.page).inner_margin(egui::Margin { left: 24, right: 24, top: 8, bottom: 16 });
        egui::Panel::bottom("credits").frame(footer).show_separator_line(false).show(ui, |ui| {
            ui.visuals_mut().hyperlink_color = c.secondary;
            ui.hyperlink_to(RichText::new("Made by cha-afk").size(13.0), "https://github.com/cha-afk");
        });
        egui::CentralPanel::default().frame(frame).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            ui.label(RichText::new("Signed in to Claude as").size(13.0).color(c.secondary));
            ui.label(medium(&info.0, 20.0).color(c.text));
            ui.label(RichText::new(format!("Last backup: {}", info.1)).size(13.0).color(c.secondary));
            ui.add_space(20.0);

            if !found.is_empty() {
                match missing_list(ui, &c, &mut found, from_codex) {
                    Choice::None => {}
                    Choice::Back => found.clear(),
                    Choice::Restore => {
                        let chosen: Vec<_> = found.drain(..).filter(|(_, ticked)| *ticked).map(|(m, _)| m).collect();
                        let job = move |h: &Path| restore(h, &chosen);
                        running = Some(("Copying chats", "That didn't work", spawn(ui.ctx(), &h, job)));
                    }
                }
                return;
            }
            let idle = running.is_none() && finding.is_none();

            for (i, (title, hint, action)) in STEPS.iter().enumerate() {
                let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), 68.0), Sense::hover());
                let stop = pos2(row.left() + 12.0, row.top() + 20.0);
                if i + 1 < STEPS.len() {
                    ui.painter().vline(stop.x, (stop.y + 16.0)..=(stop.y + 52.0), Stroke::new(1.5, c.line));
                }
                ui.painter().circle_stroke(stop, 11.0, Stroke::new(1.5, c.accent));
                ui.painter().text(stop, Align2::CENTER_CENTER, i + 1, FontId::proportional(13.0), c.accent);

                let text = Rect::from_min_max(pos2(row.left() + 40.0, row.top()), row.max);
                let mut cell = ui.new_child(UiBuilder::new().max_rect(text));
                cell.label(medium(title, 15.0).color(c.text));
                let hint = match i {
                    0 if skills_only[i] => "Skills and plugins, no chats or settings",
                    2 if skills_only[i] => "Adds just those from your latest backup",
                    _ => hint,
                };
                cell.label(RichText::new(hint).size(13.0).color(c.secondary));
                if action.is_some() {
                    cell.visuals_mut().widgets.inactive.bg_stroke = Stroke::new(1.0, c.secondary);
                    let label = RichText::new("Only skills and plugins").size(13.0).color(c.text);
                    cell.add_enabled(idle, egui::Checkbox::new(&mut skills_only[i], label));
                }

                let Some((name, busy, failed, job)) = *action else { continue };
                let job = match i {
                    0 if skills_only[i] => backup_skills,
                    2 if skills_only[i] => |h: &Path| import(h, None, true),
                    _ => job,
                };
                let button = styled(&c, name, i == 0);
                let place = Rect::from_min_size(pos2(row.right() - 88.0, row.top() + 2.0), vec2(88.0, 36.0));
                let clicked = cell.add_enabled_ui(idle, |ui| ui.put(place, button)).inner.clicked();
                if clicked {
                    COPIED.store(0, Ordering::Relaxed);
                    running = Some((busy, failed, spawn(ui.ctx(), &h, job)));
                    result = None;
                }
            }

            ui.painter().hline(ui.max_rect().x_range(), ui.cursor().top(), Stroke::new(1.0, c.line));
            ui.add_space(16.0);
            for (title, hint, name, codex) in [
                ("Chats gone from the sidebar?", "Finds the ones still on this computer", "Find", false),
                ("Continue a Codex chat in Claude", "Copies it over, Codex keeps its own", "Choose", true),
            ] {
                let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), 56.0), Sense::hover());
                let mut cell = ui.new_child(UiBuilder::new().max_rect(row));
                cell.label(medium(title, 15.0).color(c.text));
                cell.label(RichText::new(hint).size(13.0).color(c.secondary));
                let place = Rect::from_min_size(pos2(row.right() - 88.0, row.top() + 2.0), vec2(88.0, 36.0));
                if cell.add_enabled_ui(idle, |ui| ui.put(place, styled(&c, name, false))).inner.clicked() {
                    from_codex = codex;
                    finding = Some(spawn(ui.ctx(), &h, if codex { codex::find } else { find }));
                    result = None;
                }
            }

            let (title, color, details) = if finding.is_some() {
                ("Looking through your chats…".to_string(), c.text, String::new())
            } else if let Some((busy, ..)) = &running {
                ui.ctx().request_repaint_after(Duration::from_millis(100));
                (format!("{busy}…"), c.text, format!("{} files so far", COPIED.load(Ordering::Relaxed)))
            } else {
                match &result {
                    None => return,
                    Some(Ok(text)) => {
                        let (first, rest) = text.split_once('\n').unwrap_or((text, ""));
                        (first.to_string(), c.text, rest.to_string())
                    }
                    Some(Err((failed, text))) => (failed.to_string(), c.error, text.clone()),
                }
            };
            ui.painter().hline(ui.max_rect().x_range(), ui.cursor().top(), Stroke::new(1.0, c.line));
            ui.add_space(16.0);
            ScrollArea::vertical().auto_shrink([false, true]).show(ui, |ui| {
                ui.label(medium(&title, 15.0).color(color));
                ui.label(RichText::new(details).size(13.0).color(c.secondary));
            });
        });
    })
    .map_err(|e| e.to_string())
}

enum Choice {
    None,
    Back,
    Restore,
}

fn missing_list(ui: &mut egui::Ui, c: &Palette, found: &mut [(Missing, bool)], from_codex: bool) -> Choice {
    let mut choice = Choice::None;
    let n = found.len();
    let title = match (from_codex, n) {
        (true, 1) => "1 Codex chat on this computer".into(),
        (true, _) => format!("{n} Codex chats on this computer"),
        (false, 1) => "1 chat isn't in your sidebar".into(),
        (false, _) => format!("{n} chats aren't in your sidebar"),
    };
    ui.label(medium(&title, 15.0).color(c.text));
    ui.add_space(8.0);
    let list_height = ui.available_height() - 52.0;
    ScrollArea::vertical().auto_shrink([false, false]).max_height(list_height).show(ui, |ui| {
        ui.visuals_mut().widgets.inactive.bg_stroke = Stroke::new(1.0, c.secondary);
        for (chat, ticked) in found.iter_mut() {
            ui.checkbox(ticked, RichText::new(&chat.title).size(14.0).color(c.text));
            let when = ago(SystemTime::UNIX_EPOCH + Duration::from_millis(chat.last));
            let folder = chat.folder.rsplit(['/', '\\']).next().unwrap_or_default();
            let note = chat.note.map(|n| format!(", {n}")).unwrap_or_default();
            ui.horizontal(|ui| {
                ui.add_space(18.0);
                let text = RichText::new(format!("{folder}, {when}{note}")).size(13.0).color(c.secondary);
                ui.add(egui::Label::new(text).truncate());
            });
            ui.add_space(8.0);
        }
    });
    ui.add_space(12.0);
    ui.horizontal(|ui| {
        let ticked = found.iter().filter(|(_, t)| *t).count();
        let name = format!("{} {ticked}", if from_codex { "Add" } else { "Restore" });
        if ui.add_enabled(ticked > 0, styled(c, &name, true).min_size(vec2(112.0, 36.0))).clicked() {
            choice = Choice::Restore;
        }
        if ui.add(styled(c, "Back", false).min_size(vec2(88.0, 36.0))).clicked() {
            choice = Choice::Back;
        }
    });
    choice
}

fn styled(c: &Palette, name: &str, primary: bool) -> Button<'static> {
    let (fill, ink, edge) = if primary { (c.accent, c.on_accent, c.accent) } else { (c.raised, c.text, c.line) };
    Button::new(medium(name, 14.0).color(ink)).fill(fill).stroke(Stroke::new(1.0, edge)).corner_radius(8.0)
}

fn medium(text: &str, size: f32) -> RichText {
    RichText::new(text).size(size).variation(b"wght", 500.0)
}

fn fonts() -> FontDefinitions {
    let mut f = FontDefinitions::default();
    let data = FontData::from_static(include_bytes!("../assets/font/InstrumentSans.ttf"));
    f.font_data.insert("instrument".into(), Arc::new(data));
    f.families.entry(FontFamily::Proportional).or_default().insert(0, "instrument".into());
    f
}

fn ago(t: SystemTime) -> String {
    let s = t.elapsed().unwrap_or_default().as_secs();
    let (n, unit) = match s {
        0..60 => return "just now".into(),
        60..3600 => (s / 60, "minute"),
        3600..86400 => (s / 3600, "hour"),
        _ => (s / 86400, "day"),
    };
    format!("{n} {unit}{} ago", if n == 1 { "" } else { "s" })
}

fn spawn<T: Send + 'static>(ctx: &egui::Context, h: &Path, f: impl FnOnce(&Path) -> T + Send + 'static) -> Receiver<T> {
    let (tx, rx) = mpsc::channel();
    let (h, ctx) = (h.to_path_buf(), ctx.clone());
    thread::spawn(move || {
        let _ = tx.send(f(&h));
        ctx.request_repaint();
    });
    rx
}

fn status(h: &Path) -> (String, String) {
    let account = match current_account(&app_dir(h)) {
        Some((acct, _)) => {
            email_of(h, &acct).unwrap_or_else(|| format!("Account {}", acct.get(..8).unwrap_or(&acct)))
        }
        None => "Nobody yet, open Claude and sign in".into(),
    };
    let last = match latest_backup(&backups_root(h)) {
        Ok(p) => {
            let when = match fs::metadata(&p).and_then(|m| m.created()) {
                Ok(t) => ago(t),
                Err(_) => p.file_name().unwrap_or_default().to_string_lossy().into_owned(),
            };
            when + if is_skills_only(&p) { ", skills and plugins only" } else { "" }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => "none yet".into(),
        Err(e) => e.to_string(),
    };
    (account, last)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ago_reads_naturally() {
        let before = |s| ago(SystemTime::now() - Duration::from_secs(s));
        assert_eq!(before(5), "just now");
        assert_eq!(before(60), "1 minute ago");
        assert_eq!(before(7200), "2 hours ago");
        assert_eq!(before(86400 * 3), "3 days ago");
    }
}
