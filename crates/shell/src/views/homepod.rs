//! 从快捷设置切换房间、调节音量和分配应用。
mod motion;
pub use motion::ProfileMotion;
use std::time::Instant;
use super::{bar, quick};
use crate::state::*;
use crate::ui::{g, Ctx, Kind, Role, Ui};
use smooth_core::color::{rgb, Color, Palette};
use smooth_core::i18n::{language_code, tr};
use smooth_core::{rect, Rect};
use smooth_platform::homepod::{app_key, Cmd, Failure, Phase, Room, Route, Scene, Settings};

fn t(zh: &'static str, en: &'static str) -> &'static str {
    if language_code().starts_with("zh") {
        zh
    } else {
        en
    }
}

pub(super) fn computer() -> &'static str {
    t("这台电脑", "This PC")
}
fn devices() -> &'static str {
    t("多音箱", "Speakers")
}
fn apps() -> &'static str {
    t("应用分流", "App routing")
}
fn follow() -> &'static str {
    t("跟随投放", "Selected speakers")
}

fn tint(c: Palette) -> Color {
    if c.edge.is_some() {
        c.accent
    } else if c.dark {
        rgb(0xbfb5ff)
    } else {
        rgb(0x6557d1)
    }
}

fn on_tint(c: Palette) -> Color {
    if c.edge.is_some() {
        c.on_accent
    } else if c.dark {
        rgb(0x211b42)
    } else {
        Color::WHITE
    }
}

fn issue(f: Failure) -> &'static str {
    match f {
        Failure::Busy => t("音箱使用中", "Speaker busy"),
        Failure::Offline => t("音箱离线", "Speaker offline"),
        Failure::Changed => t("设备已变更", "Device changed"),
        Failure::Pairing => t("请检查隔空播放权限", "Check AirPlay access"),
        Failure::Setup => t("无法开始投放", "Setup failed"),
        Failure::Timing => t("音箱无法对时", "Timing unavailable"),
        Failure::Closed => t("音箱已断开", "Disconnected"),
        Failure::Network => t("连接中断", "Connection lost"),
        Failure::Capture => t("电脑输出不可用", "PC audio unavailable"),
        Failure::Routing => t("应用分流不可用", "Routing unavailable"),
        Failure::Settings => t("无法读写投放设置", "Settings unavailable"),
    }
}

pub fn title(page: &PodPage) -> String {
    match page {
        PodPage::Main => "AirPlay",
        PodPage::Profiles => t("声音方案", "Sound profiles"),
        PodPage::Manage(name) | PodPage::Delete(name) | PodPage::Overwrite(name) => return name.clone(),
        PodPage::Name(Some(_)) => t("重命名", "Rename"),
        PodPage::Name(None) => t("保存为新方案", "Save as new profile"),
        PodPage::Speakers => devices(),
        PodPage::Apps => apps(),
        PodPage::Pick(_) => t("播放到", "Play to"),
    }
    .into()
}

fn open(page: PodPage) -> Act {
    Act::Open(What::HomePod(page))
}
fn cast(cmd: Cmd) -> Act {
    Act::HomePod(cmd)
}

fn airplay(ui: &Ui, r: Rect, ink: Color) {
    let x = r.cx();
    let y = r.cy() - 1.5;
    for radius in [4.4, 7.8] {
        ui.p.arc(x, y, radius, 1.55, -0.375, 0.375, ink);
    }
    for i in 0..8 {
        let w = 1.25 + i as f32 * 1.4;
        ui.p.fill(rect(x - w / 2., y + 0.5 + i as f32, w, 1.3), 0.65, ink);
    }
}

fn pod(ui: &Ui, r: Rect, mini: bool, pair: bool, ink: Color) {
    let (w, h) = if mini { (27., 24.) } else { (23., 29.) };
    let radius = if mini { 12. } else { 8. };
    let draw = |x: f32, k: f32, ink: Color| {
        let shape = rect(x - w * k / 2., r.cy() - h * k / 2., w * k, h * k);
        ui.p.fill_gradient(shape, radius * k, &[(0., ink.alpha(0.12)), (0.48, ink.alpha(0.04)), (1., ink.alpha(0.2))], true);
        ui.p.stroke(shape, radius * k, 1.6, ink);
        ui.p.fill(rect(x - 5.4 * k, shape.y + 3.5 * k, 10.8 * k, 2.8 * k), 1.4, ink);
        for row in 0..3 {
            for dot in 0..4 {
                ui.p.circle(x + (dot as f32 - 1.5) * 3.0 * k, r.cy() + row as f32 * 2.7 * k, 0.55 * k, ink.alpha(0.66));
            }
        }
    };
    if pair {
        draw(r.cx() - 10.5, 0.78, ink);
        draw(r.cx() + 10.5, 0.78, ink);
    } else {
        draw(r.cx(), 1., ink);
    }
}

fn check(ui: &Ui, r: Rect, active: bool) {
    let c = ui.c;
    if active {
        ui.p.circle(r.cx(), r.cy(), 8., tint(c));
        ui.p.icon(g::CHECK, r, 10., on_tint(c));
    } else {
        ui.p.stroke(r.center(16., 16.), 8., 1.35, c.faint);
    }
}

fn selection(cfg: &Settings, ids: &[String]) -> bool {
    ids.len() == cfg.selected.len() && ids.iter().all(|id| cfg.selected.contains(id))
}

fn level(st: &State) -> f32 {
    let (v, mute) = st.output_level();
    if mute {
        0.
    } else {
        v
    }
}

fn destination(st: &State) -> String {
    let state = &st.homepod;
    match state.phase {
        Phase::Connecting => tr("Connecting…").into(),
        Phase::Failed(f) => issue(f).into(),
        Phase::Playing => state.cfg.label(&state.cfg.outputs()),
        Phase::Computer => computer().into(),
    }
}

/// 从状态区或音量条旁打开投放面板，右键切回上次的输出。
pub(super) fn entry(ui: &mut Ui, r: Rect, status: bool) {
    let (st, c) = (ui.st, ui.c);
    let on = st.homepod.remote();
    let active = if status { tint(c) } else { c.on_accent };
    if !status && on {
        ui.p.fill(r, r.h / 2., c.accent);
    }
    let ink = if matches!(st.homepod.phase, Phase::Failed(_)) {
        c.warn
    } else if on {
        active
    } else {
        c.text
    };
    if !status {
        airplay(ui, r, ink);
    } else if st.homepod.streaming() {
        let body = r.center(14., 16.);
        ui.p.stroke(body, 5.4, 1.4, ink);
        ui.p.ellipse(body.cx(), body.y + 4., 4.1, 1.3, ink);
    } else {
        ui.p.icon(g::SCREEN, r, 16., ink);
    }
    let output = destination(st);
    let label = format!("AirPlay · {output}");
    let action = if status { Act::Toggle(What::HomePod(PodPage::Main)) } else { open(PodPage::Main) };
    let spot = ui.spot(r, "AirPlay", r.h / 2., action);
    spot.detail = output;
    spot.tip = Some(label);
    if !st.homepod.cfg.selected.is_empty() {
        spot.alt = cast(st.homepod.swap());
    }
}

pub(super) fn sound_row(ui: &mut Ui, r: Rect) {
    let (st, c) = (ui.st, ui.c);
    let on = st.homepod.remote();
    if on {
        ui.chosen(r, 12., 0.22);
    } else {
        ui.plate(r, 12., c.card);
    }
    let mut row = r.inset(11., 0.);
    airplay(ui, row.cut_left(24.), if on { tint(c) } else { c.text });
    row.cut_left(8.);
    ui.p.icon(g::RIGHT, row.cut_right(18.), 11., c.dim);
    row.cut_right(6.);
    let name = if matches!(st.homepod.phase, Phase::Computer) { "AirPlay".into() } else { format!("AirPlay · {}", destination(st)) };
    ui.text(&name, row, 13., if on { 600 } else { 400 }, c.text);
    ui.spot(r, &name, 12., open(PodPage::Main));
}

fn tile(ui: &mut Ui, r: Rect, room: Option<&Room>) {
    let (st, c) = (ui.st, ui.c);
    let state = &st.homepod;
    let selected = room.map_or(!state.remote(), |room| state.remote() && selection(&state.cfg, &room.members));
    let label = room.map_or(computer(), |room| room.name.as_str());
    let action = room.map_or(Cmd::Computer, |r| Cmd::Select(r.members.clone()));
    let ink = if selected { tint(c) } else { c.text };
    if selected && c.edge.is_none() {
        ui.p.fill(r, 17., if c.dark { rgb(0x494171) } else { rgb(0xd4d0ff) });
    } else {
        ui.plate(r, 17., c.well);
        if selected {
            ui.chosen(r, 17., 0.2);
        }
    }
    let icon = rect(r.x, r.y + 12., r.w, 33.);
    if let Some(room) = room {
        pod(ui, icon, room.mini, room.members.len() > 1, ink);
    } else {
        ui.p.icon(g::SCREEN, icon, 28., ink);
    }
    if selected {
        check(ui, rect(r.right() - 26., r.y + 8., 17., 17.), true);
    }
    let connecting = selected && room.is_some() && state.phase == Phase::Connecting;
    ui.center(if connecting { tr("Connecting…") } else { label }, rect(r.x + 5., r.bottom() - 32., r.w - 10., 22.), 13.5, if selected { 600 } else { 500 }, c.text);
    let spot = ui.spot(r, label, 17., cast(action));
    spot.role = Role::Radio(selected);
    spot.tip = Some(label.into());
}

fn slider(ui: &mut Ui, r: Rect, v: f32, label: &str, slide: Slide) {
    let c = ui.c;
    let line = rect(r.x, r.cy() - 2.75, r.w, 5.5);
    let shown = if matches!(slide, Slide::Volume) { ui.st.profile_motion.borrow_mut().volume(v, Instant::now()) } else { v };
    let x = r.x + r.w * shown.clamp(0., 1.);
    ui.p.fill(line, 3., c.track);
    ui.p.fill(rect(line.x, line.y, x - line.x, line.h), 3., tint(c));
    ui.p.circle(x, r.cy(), 7.25, tint(c));
    let s = ui.spot(r.center(r.w, 26.), label, 12., Act::Slide(slide));
    s.value = v;
    s.role = Role::Slider;
    s.glow = None;
}

fn music_offset(ui: &mut Ui, r: Rect, ms: i32) {
    let c = ui.c;
    let title = t("进度、歌词和频谱", "Time, lyrics & spectrum");
    let value = if ms == 0 { t("自动", "Auto").into() } else { format!("{ms:+} ms") };
    let mut row = r.inset(4., 0.);
    let reset = row.cut_right(56.);
    let later = row.cut_right(58.);
    let amount = row.cut_right(78.);
    let earlier = row.cut_right(58.);
    ui.text(t("进度与歌词", "Time & lyrics"), row.inset(5., 0.), 13., 500, c.text);
    ui.center(&value, amount, 13., 600, if ms == 0 { c.dim } else { tint(c) });
    for (area, label, target) in [(earlier, t("提前", "Earlier"), ms - 20), (later, t("延后", "Later"), ms + 20), (reset, t("重置", "Reset"), 0)] {
        if target == ms || target.abs() > Settings::MAX_MUSIC_OFFSET {
            ui.center(label, area, 13., 600, c.faint);
            continue;
        }
        let kind = if area == reset { Kind::Quiet } else { Kind::Normal };
        let spot = ui.button(area, None, label, kind, cast(Cmd::MusicOffset(target)));
        spot.label = if area == reset { format!("{title} · {label}") } else { format!("{title} · {label} 20 ms") };
        spot.tip = Some(spot.label.clone());
        spot.detail = value.clone();
    }
}

fn profiles(ui: &mut Ui, mut row: Rect) {
    let cfg = &ui.st.homepod.cfg;
    let more = cfg.profiles.len() > 3;
    let add = t("保存为新方案", "Save as new profile");
    if cfg.profiles.is_empty() {
        ui.button(row, Some(g::ADD), add, Kind::Normal, open(PodPage::Name(None)));
        return;
    }
    let button = row.cut_right(36.);
    if more {
        ui.button(button, None, "•••", Kind::Quiet, open(PodPage::Profiles)).tip = Some(title(&PodPage::Profiles));
    } else {
        ui.icon_button(button, g::ADD, add, open(PodPage::Name(None)));
    }
    row.cut_right(6.);
    let now = Instant::now();
    let mut motion = ui.st.profile_motion.borrow_mut();
    let selected = motion.pending.clone().or_else(|| cfg.active_profile.clone());
    let start = cfg.profiles.iter().position(|p| Some(&p.name) == selected.as_ref()).unwrap_or(0).saturating_sub(2);
    let visible = &cfg.profiles[start..(start + 3).min(cfg.profiles.len())];
    let choices = visible
        .iter()
        .map(|p| {
            let active = Some(&p.name) == selected.as_ref();
            let dirty = active && motion.pending.is_none() && p.modified(cfg);
            let mut label = p.name.clone();
            let width = row.w / visible.len() as f32 + 16.;
            while ui.p.measure(&label, 12.5, 600) > width - 20. && label.chars().count() > 1 {
                label.pop();
            }
            if label != p.name {
                label.push('…');
            }
            if dirty {
                label.push(' ');
                label.push('•');
            }
            (label, active, cast(Cmd::Apply(p.name.clone())))
        })
        .collect::<Vec<_>>();
    ui.plate(row, 13., ui.c.well);
    let mut left = row.inset(3., 3.);
    let room = left.w - (choices.len() - 1) as f32 * 3.;
    let widths: Vec<_> = choices.iter().map(|(label, _, _)| ui.p.measure(label.trim_end_matches(" •"), 12.5, 600) + 24.).collect();
    let total = widths.iter().sum::<f32>();
    let cells: Vec<_> = widths.into_iter().map(|width| {
        let cell = left.cut_left(if total > room { width * room / total } else { width + (room - total) / choices.len() as f32 });
        left.cut_left(3.);
        cell
    }).collect();
    if let Some(index) = choices.iter().position(|(_, on, _)| *on) {
        motion.highlight(ui, cells[index], now);
    }
    for (i, (p, (label, active, act))) in visible.iter().zip(&choices).enumerate() {
        let ink = motion.ink(i, *active, now, ui.c);
        ui.center(label, cells[i].inset(3., 0.), 12.5, 600, ink);
        let spot = ui.spot(cells[i], label, 10., act.clone());
        spot.role = Role::Radio(*active);
        spot.alt = open(PodPage::Manage(p.name.clone()));
        spot.label = p.name.clone();
        if *active && motion.pending.is_none() && p.modified(cfg) {
            spot.detail = t("已修改", "Modified").into();
            spot.tip = Some(format!("{} · {}", p.name, spot.detail));
        } else if spot.label != *label {
            spot.tip = Some(p.name.clone());
        }
    }
}

fn management(ui: &mut Ui, page: &PodPage, mut a: Rect) {
    match page {
        PodPage::Manage(name) => {
            for (label, target) in [
                (t("重命名", "Rename"), PodPage::Name(Some(name.clone()))),
                (t("用当前配置覆盖", "Overwrite with current settings"), PodPage::Overwrite(name.clone())),
                (t("另存为新方案", "Save current as new"), PodPage::Name(None)),
                (t("删除方案", "Delete profile"), PodPage::Delete(name.clone())),
            ] {
                ui.button(a.cut_top(36.), None, label, Kind::Normal, open(target));
                a.cut_top(7.);
            }
        }
        PodPage::Name(old) => {
            let text = ui.st.draft(Field::ProfileName).trim();
            let valid = ui.st.homepod.cfg.valid_profile_name(text);
            ui.field(a.cut_top(40.), Field::ProfileName, t("方案名称", "Profile name"), None, 14.);
            let hint = a.cut_top(32.);
            if !valid && !text.is_empty() && old.as_deref() != Some(text) {
                ui.center(t("名称重复或超过 24 个字符", "Duplicate or over 24 characters"), hint, 12., 400, ui.c.warn);
            }
            ui.button(a.cut_top(36.), None, t("保存", "Save"), if valid { Kind::Primary } else { Kind::Normal }, if valid { Act::Submit(Field::ProfileName) } else { Act::None });
        }
        PodPage::Delete(name) | PodPage::Overwrite(name) => {
            let (prompt, label, cmd) = if matches!(page, PodPage::Delete(_)) {
                (t("删除后无法恢复", "Deletion cannot be undone"), tr("Delete"), Cmd::DeleteProfile(name.clone()))
            } else {
                (t("当前配置将替换已保存的配置", "Replace saved settings with current settings"), t("覆盖保存", "Overwrite"), Cmd::SaveProfile(name.clone()))
            };
            ui.center(prompt, a.cut_top(54.), 13., 500, ui.c.warn);
            let buttons = a.cut_top(36.).columns(2, 8.);
            ui.button(buttons[0], None, tr("Cancel"), Kind::Normal, open(PodPage::Manage(name.clone())));
            ui.button(buttons[1], None, label, Kind::Primary, cast(cmd));
        }
        _ => {}
    }
}

fn summary(st: &State) -> Vec<String> {
    let cfg = &st.homepod.cfg;
    if cfg.active_profile.is_none() || !st.homepod.remote() {
        return vec![];
    }
    let mut keys = cfg.apps.keys().take(2).cloned().collect::<Vec<_>>();
    for exe in ["cloudmusic.exe", "msedge.exe"] {
        if keys.len() == 2 {
            break;
        }
        if !keys.iter().any(|k| k.rsplit('\\').next().is_some_and(|n| n.trim_end_matches(".exe") == exe.trim_end_matches(".exe"))) {
            keys.push(exe.into());
        }
    }
    keys.sort();
    keys
}

fn main(ui: &mut Ui, mut a: Rect) {
    let (st, c) = (ui.st, ui.c);
    let state = &st.homepod;
    let cfg = &state.cfg;
    let mut header = a.cut_top(36.);
    ui.icon_button(header.cut_left(34.).center(32., 32.), g::BACK, tr("Back"), Act::Open(What::Quick(Quick::Main)));
    ui.icon_button(header.cut_right(34.).center(32., 32.), g::REFRESH, tr("Refresh"), cast(Cmd::Refresh));
    let now = Instant::now();
    st.profile_motion.borrow_mut().header(ui, header, now);
    a.cut_top(12.);
    profiles(ui, a.cut_top(36.));
    a.cut_top(10.);
    let mut rooms = cfg.rooms();
    if state.remote() && !rooms.iter().any(|r| selection(cfg, &r.members)) {
        rooms.insert(0, Room { members: cfg.selected.clone(), name: cfg.label(&cfg.selected), mini: false });
    }
    rooms.sort_by_key(|r| !selection(cfg, &r.members));
    let row = a.cut_top(84.);
    let cells = row.columns(rooms.len().clamp(1, 2) + 1, 8.);
    tile(ui, cells[0], None);
    if rooms.is_empty() {
        let r = cells[1];
        ui.plate(r, 17., c.well);
        ui.p.icon(g::REFRESH, rect(r.x, r.y + 11., r.w, 33.), 23., c.dim);
        let label = t("查找音箱", "Find speakers");
        ui.center(label, rect(r.x, r.bottom() - 32., r.w, 22.), 13.5, 500, c.text);
        ui.spot(r, label, 17., cast(Cmd::Refresh));
    }
    for (room, r) in rooms.iter().zip(cells.into_iter().skip(1)) {
        tile(ui, r, Some(room));
    }
    if let Some((name, error)) = &cfg.retry_profile {
        a.cut_top(4.);
        let mut r = a.cut_top(28.);
        ui.button(r.cut_right(65.), None, t("重试", "Retry"), Kind::Quiet, cast(Cmd::Apply(name.clone())));
        ui.text(&format!("{} · {}", issue(*error), name), r.inset(7., 0.), 12.5, 500, c.warn);
    } else if let Phase::Failed(error) = state.phase {
        a.cut_top(4.);
        let r = a.cut_top(28.);
        let retry = t("重试", "Retry");
        ui.text(issue(error), r.inset(7., 0.), 12.5, 500, c.warn);
        if !cfg.selected.is_empty() {
            ui.button(rect(r.right() - 65., r.y, 65., r.h), None, retry, Kind::Quiet, cast(state.swap()));
        }
    }
    a.cut_top(12.);
    let mut volume = a.cut_top(42.);
    ui.plate(volume, 21., c.well);
    volume.cut_left(5.);
    let mute = volume.cut_left(37.).center(36., 36.);
    let muted = st.output_level().1;
    ui.p.icon(bar::volume_glyph(st), mute, 16., c.text);
    ui.spot(mute, if muted { tr("Unmute") } else { tr("Mute") }, 18., Act::Mute).role = Role::Toggle(muted);
    volume.cut_right(13.);
    ui.right(&bar::percent(level(st)), volume.cut_right(45.), 13., 600, c.text);
    slider(ui, volume.inset(8., 0.), level(st), tr("Volume"), Slide::Volume);
    a.cut_top(12.);
    for (i, exe) in summary(st).into_iter().enumerate() {
        let r = a.cut_top(28.).inset(8., 0.);
        let label = match exe.rsplit('\\').next().unwrap_or_default().trim_end_matches(".exe") {
            "cloudmusic" => t("网易云音乐", "NetEase Music").into(),
            "msedge" => "Edge".into(),
            _ => st.app_name(&exe),
        };
        let route = cfg.route(&exe);
        let ids = cfg.destinations(&route);
        let icon = if ids.is_empty() { g::SCREEN } else { g::SPEAKER };
        let dest = if route == Route::Both {
            route_name(cfg, route)
        } else if ids.is_empty() {
            computer().into()
        } else {
            cfg.label(ids)
        };
        let cells = r.columns(2, 8.);
        ui.text(&label, cells[0], 13., 500, c.text);
        st.profile_motion.borrow_mut().route(ui, i, cells[1], (dest.clone(), icon), now);
        ui.spot(r, &label, 9., open(PodPage::Pick(exe))).detail = dest;
    }
    let mut scene = a.cut_top(38.);
    let moon = scene.cut_right(38.);
    scene.cut_right(9.);
    let labels = [t("推荐", "Auto"), t("游戏", "Game"), t("影视", "Movie"), t("音乐", "Music")];
    let choices = Scene::ALL.into_iter().zip(labels).map(|(s, l)| (l.into(), s == cfg.scene, cast(Cmd::Scene(s)))).collect::<Vec<_>>();
    ui.segments(scene, &choices);
    let night = st.profile_motion.borrow_mut().night(cfg.night, now);
    ui.plate(moon, 19., c.well.mix(tint(c), night));
    ui.p.icon(g::MOON, moon, 16., c.text.mix(on_tint(c), night));
    let label = t("夜间模式", "Night mode");
    let spot = ui.spot(moon, label, 19., cast(Cmd::Night));
    spot.tip = Some(label.into());
    spot.role = Role::Toggle(cfg.night);
    a.cut_top(12.);
    music_offset(ui, a.cut_top(32.), cfg.music_offset_ms);
    a.cut_top(9.);
    let buttons = a.cut_top(32.).columns(2, 10.);
    for (r, page, icon, label) in [(buttons[0], PodPage::Speakers, g::SLIDERS, devices()), (buttons[1], PodPage::Apps, g::APPS, apps())] {
        let w = ui.p.measure(label, 12.5, 600) + 24.;
        let mut row = r.center(w, r.h);
        ui.p.icon(icon, row.cut_left(16.), 14., c.dim);
        row.cut_left(8.);
        ui.text(label, row, 12.5, 600, c.dim);
        ui.spot(r, label, 13., open(page));
    }
}

fn applications(st: &State) -> Vec<String> {
    let mut out: Vec<_> = st.sound.sessions.iter().filter(|s| !s.exe.is_empty()).map(|s| s.exe.clone()).collect();
    for key in st.homepod.cfg.apps.keys() {
        if !out.iter().any(|s| app_key(s) == *key || app_key(s).rsplit('\\').next().is_some_and(|f| f == key || f.trim_end_matches(".exe") == key)) {
            out.push(key.clone());
        }
    }
    out
}

fn options(cfg: &Settings) -> Vec<(Route, String)> {
    let mut rows = vec![(Route::Follow, t("跟随默认", "Default").into()), (Route::Computer, computer().into())];
    if !cfg.selected.is_empty() {
        if cfg.local_default || cfg.apps.values().any(|r| *r == Route::Selected) {
            rows.push((Route::Selected, follow().into()));
        }
        rows.push((Route::Both, t("电脑和投放音箱", "PC and speakers").into()));
    }
    for room in cfg.rooms() {
        let grouped = room.members.len() > 1;
        let name = if grouped && room.members.iter().any(|id| cfg.speaker(id).is_some_and(|s| s.name == room.name)) { format!("{} · {}", room.name, t("立体声", "Stereo")) } else { room.name };
        rows.push((Route::Speakers(room.members.clone()), name));
        if grouped {
            for id in room.members {
                if let Some(s) = cfg.speaker(&id) {
                    rows.push((Route::Speakers(vec![id]), s.name.clone()));
                }
            }
        }
    }
    rows
}

fn route_name(cfg: &Settings, route: Route) -> String {
    match route {
        Route::Computer => computer().to_string(),
        Route::Both => t("两边播放", "Both").into(),
        Route::Follow => t("跟随默认", "Default").into(),
        Route::Selected => follow().into(),
        Route::Speakers(ids) => cfg.label(&ids),
    }
}

fn rows_height(st: &State, page: &PodPage) -> f32 {
    match page {
        PodPage::Apps => applications(st).len().max(1) as f32 * 52.,
        PodPage::Speakers => st.homepod.cfg.speakers.len().max(1) as f32 * 68.,
        PodPage::Pick(_) => options(&st.homepod.cfg).len() as f32 * 48.,
        PodPage::Profiles => (st.homepod.cfg.profiles.len() + 1) as f32 * 46.,
        PodPage::Manage(_) => 172.,
        _ => 0.,
    }
}

pub fn size(st: &State, ctx: Ctx, page: &PodPage) -> (f32, f32) {
    let h = match page {
        PodPage::Main => 399. + summary(st).len() as f32 * 28. + if st.homepod.cfg.retry_profile.is_some() || matches!(st.homepod.phase, Phase::Failed(_)) { 32. } else { 0. },
        _ => (82. + rows_height(st, page) + if *page == PodPage::Apps { 53. } else { 0. }).clamp(214., 490.),
    };
    (quick::W.min(ctx.w - 16.), h.min(ctx.h - 16.))
}

pub fn draw(ui: &mut Ui, page: &PodPage) {
    let (st, c) = (ui.st, ui.c);
    let mut a = ui.p.area().inset(16., 16.);
    if *page == PodPage::Main {
        return main(ui, a);
    }
    let mut header = a.cut_top(38.);
    let back = match page {
        PodPage::Pick(_) => PodPage::Apps,
        _ => PodPage::Main,
    };
    ui.icon_button(header.cut_left(36.).center(34., 34.), g::BACK, tr("Back"), open(back));
    let refresh = header.cut_right(36.);
    if *page == PodPage::Speakers {
        ui.icon_button(refresh.center(34., 34.), g::REFRESH, tr("Refresh"), cast(Cmd::Refresh));
    }
    let name = if let PodPage::Pick(key) = page { st.app_name(key) } else { title(page) };
    ui.center(&name, header, 16., 600, c.text);
    a.cut_top(10.);
    if *page == PodPage::Apps {
        let mut line = a.cut_top(40.);
        ui.text(t("其他应用", "Other apps"), line.cut_left(106.).inset(6., 0.), 13., 600, c.text);
        let local = st.homepod.cfg.local_default;
        ui.segments(line, &[(follow().into(), !local, cast(Cmd::LocalDefault(false))), (computer().into(), local, cast(Cmd::LocalDefault(true)))]);
        a.cut_top(13.);
    }
    if matches!(page, PodPage::Name(_) | PodPage::Manage(_) | PodPage::Delete(_) | PodPage::Overwrite(_)) {
        return management(ui, page, a);
    }
    ui.out.body = Some((a, rows_height(st, page)));
}

pub fn body(ui: &mut Ui, page: &PodPage) {
    let (st, c) = (ui.st, ui.c);
    let mut a = ui.p.area();
    let state = &st.homepod;
    let cfg = &state.cfg;
    match page {
        PodPage::Speakers => {
            if cfg.speakers.is_empty() {
                ui.center(t("未找到 HomePod", "No HomePods found"), a, 13., 400, c.dim);
            }
            for s in &cfg.speakers {
                let active = state.remote() && cfg.selected.contains(&s.id);
                let mut selected = if state.remote() { cfg.selected.clone() } else { vec![] };
                if active {
                    selected.retain(|id| *id != s.id);
                } else {
                    selected.push(s.id.clone());
                }
                let cmd = if selected.is_empty() { Cmd::Computer } else { Cmd::Select(selected) };
                let r = a.cut_top(68.).inset(0., 3.);
                ui.plate(r, 15., c.well);
                let mut row = r.inset(12., 5.);
                let mark = row.cut_left(24.);
                check(ui, mark, active);
                row.cut_left(10.);
                let mut label = row.cut_top(24.);
                ui.right(&bar::percent(s.volume), label.cut_right(52.), 12.5, 600, c.dim);
                ui.text(&s.name, label, 13.5, 600, if active { tint(c) } else { c.text });
                ui.spot(r, &s.name, 15., cast(cmd)).role = Role::Toggle(active);
                slider(ui, row.inset(7., 0.), s.volume, &format!("{} {}", s.name, tr("Volume")), Slide::Speaker(s.id.clone()));
            }
        }
        PodPage::Apps => {
            let programs = applications(st);
            if programs.is_empty() {
                ui.center(tr("Nothing is playing"), a, 13., 400, c.dim);
            }
            for exe in programs {
                let r = a.cut_top(52.).inset(0., 2.);
                let mut row = r.inset(10., 0.);
                let label = st.app_name(&exe);
                let route = cfg.route(&exe);
                let name = route_name(cfg, route.clone());
                ui.plate(r, 13., c.well);
                ui.picture(&IconRef::App(exe.clone()), row.cut_left(32.).center(27., 27.));
                row.cut_left(8.);
                ui.p.icon(g::RIGHT, row.cut_right(14.), 11., c.dim);
                row.cut_right(5.);
                let w = (ui.p.measure(&name, 12.5, 500) + 3.).min(120.);
                ui.right(&name, row.cut_right(w), 12.5, 500, if route == Route::Follow { c.dim } else { tint(c) });
                row.cut_right(8.);
                ui.text(&label, row, 13.5, 600, c.text);
                ui.spot(r, &label, 13., open(PodPage::Pick(exe))).detail = name;
            }
        }
        PodPage::Pick(key) => {
            let current = cfg.route(key);
            for (route, name) in options(cfg) {
                let selected = current == route;
                let r = a.cut_top(48.).inset(0., 2.);
                let mut row = r.inset(12., 0.);
                if selected {
                    ui.p.fill(r, 13., tint(c).alpha(0.18));
                }
                check(ui, row.cut_right(24.), selected);
                ui.text(&name, row, 13.5, if selected { 600 } else { 400 }, c.text);
                ui.spot(r, &name, 13., cast(Cmd::Route(key.clone(), route))).role = Role::Radio(selected);
            }
        }
        PodPage::Profiles => {
            ui.button(a.cut_top(46.).inset(0., 4.), Some(g::ADD), t("保存为新方案", "Save as new profile"), Kind::Normal, open(PodPage::Name(None)));
            for p in &cfg.profiles {
                let mut row = a.cut_top(46.).inset(0., 4.);
                let manage = open(PodPage::Manage(p.name.clone()));
                ui.icon_button(row.cut_right(38.), g::EDIT, t("管理方案", "Manage profile"), manage.clone());
                let kind = if cfg.active_profile.as_ref() == Some(&p.name) { Kind::Primary } else { Kind::Normal };
                ui.button(row, None, &p.name, kind, cast(Cmd::Apply(p.name.clone()))).alt = manage;
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::tests::{screen, state, Easel};
    use smooth_core::config::Island;
    use smooth_platform::homepod::Speaker;

    fn example() -> State {
        let mut st = state();
        st.cfg.quick.homepod = true;
        let cfg = &mut st.homepod.cfg;
        for i in 1..=3 {
            cfg.speakers.push(Speaker {
                id: i.to_string(),
                name: format!("Device {i}"),
                address: [192, 0, 2, i].into(),
                port: 7000,
                pair: if i < 3 { "pair".into() } else { String::new() },
                room: "Living room".into(),
                mini: false,
                volume: 0.28,
                delay_ms: 0,
                channel: 0,
            });
        }
        cfg.selected = vec!["1".into(), "2".into()];
        st.homepod.phase = Phase::Playing;
        st.sound.muted = true;
        st
    }

    #[test]
    fn mixer_separates_pc_other_outputs_and_routed_speakers() {
        use smooth_platform::audio::Device;
        let mut st = example();
        st.mixer = true;
        st.sound.device = "pc".into();
        for (id, v) in [("pc", 0.32), ("usb", 0.53)] {
            st.sound.devices.push(Device { id: id.into(), name: id.into(), level: Some((v, false)), ..Default::default() });
        }
        st.homepod.cfg.apps.insert("music".into(), Route::Speakers(vec!["3".into()]));
        let easel = Easel::new();
        let ctx = screen(720.);
        for page in [Quick::Main, Quick::Sound] {
            let out = easel.draw(&st, ctx, (340., 700.), |ui| quick::body(ui, page));
            let levels: Vec<_> = out
                .spots
                .iter()
                .filter_map(|spot| match &spot.act {
                    Act::Slide(Slide::Output(id) | Slide::Speaker(id)) => Some((id.as_str(), spot.value)),
                    _ => None,
                })
                .collect();
            assert_eq!(levels, [("pc", 0.32), ("usb", 0.53), ("1", 0.28), ("2", 0.28), ("3", 0.28)]);
        }
        st.homepod.preview(&Cmd::Speaker("3".into(), 0.15));
        assert_eq!(st.homepod.cfg.speaker("3").unwrap().volume, 0.15);
        assert_eq!(st.homepod.cfg.speaker("1").unwrap().volume, 0.28);
        st.homepod.cfg.apps.clear();
        let out = easel.draw(&st, ctx, (340., 700.), |ui| quick::body(ui, Quick::Main));
        assert!(!out.spots.iter().any(|s| matches!(&s.act, Act::Slide(Slide::Output(id)) if id == "pc")));
    }

    #[test]
    fn profile_panel_returns_to_active_choice_and_keeps_retry_on_failure() {
        let easel = Easel::new();
        let mut st = example();
        let ctx = screen(720.);
        st.homepod.cfg.active_profile = Some("办公".into());
        st.homepod.cfg.profiles[1].name = "客厅观影方案".into();
        let render = |st: &State| easel.draw(st, ctx, size(st, ctx, &PodPage::Main), |ui| draw(ui, &PodPage::Main));
        let initial = render(&st);
        let selected = |out: &crate::ui::Out| {
            let spot = out.spots.iter().find(|s| matches!(s.role, Role::Radio(true)) && matches!(s.act, Act::HomePod(Cmd::Apply(_)))).unwrap();
            (spot.label.clone(), spot.r.w)
        };
        let (office, width) = selected(&initial);
        assert_eq!(office, "办公");
        st.profile_motion.get_mut().begin(1, "客厅观影方案".into());
        let (movie, wide) = selected(&render(&st));
        assert_eq!(movie, "客厅观影方案");
        assert!(wide > width);
        st.homepod.request = 1;
        st.homepod.cfg.retry_profile = Some((movie.clone(), Failure::Offline));
        st.profile_motion.get_mut().receive(&st.homepod, Instant::now());
        let failed = render(&st);
        assert_eq!(selected(&failed).0, office);
        assert_eq!(failed.spots.iter().filter(|s| matches!(&s.act, Act::HomePod(Cmd::Apply(name)) if name == &movie)).count(), 2);
    }

    #[test]
    fn profile_controls_switch_manage_and_show_unsaved_changes() {
        let easel = Easel::new();
        let mut st = example();
        let ctx = screen(720.);
        st.homepod.cfg.active_profile = Some("办公".into());
        st.homepod.cfg.retry_profile = Some(("观影".into(), Failure::Offline));
        let bounds = size(&st, ctx, &PodPage::Main);
        let out = easel.draw(&st, ctx, bounds, |ui| draw(ui, &PodPage::Main));
        let office = out.spots.iter().find(|s| matches!(&s.act,Act::HomePod(Cmd::Apply(n)) if n=="办公")).unwrap();
        assert!(matches!(&office.alt,Act::Open(What::HomePod(PodPage::Manage(n))) if n=="办公"));
        assert!(!office.detail.is_empty());
        assert_eq!(out.spots.iter().filter(|s| matches!(&s.act,Act::HomePod(Cmd::Apply(n)) if n=="观影")).count(), 2);
        assert_eq!(out.spots.iter().filter(|s| matches!(&s.act, Act::Open(What::HomePod(PodPage::Pick(_))))).count(), 2);
        assert!(out.spots.iter().all(|s| s.r.bottom() <= bounds.1));
        for page in [PodPage::Manage("办公".into()), PodPage::Name(None), PodPage::Delete("办公".into()), PodPage::Overwrite("办公".into())] {
            let bounds = size(&st, ctx, &page);
            let out = easel.draw(&st, ctx, bounds, |ui| draw(ui, &page));
            assert!(out.spots.len() >= 3);
            assert!(out.spots.iter().all(|s| s.r.bottom() <= bounds.1));
        }
    }

    #[test]
    fn airplay_music_offset_steps_and_resets_without_changing_the_output() {
        let easel = Easel::new();
        let mut st = example();
        let ctx = screen(720.);
        let controls = |st: &State| {
            let out = easel.draw(st, ctx, size(st, ctx, &PodPage::Main), |ui| draw(ui, &PodPage::Main));
            out.spots
                .into_iter()
                .filter_map(|s| {
                    let Act::HomePod(Cmd::MusicOffset(ms)) = s.act else { return None };
                    assert!(!s.label.is_empty() && !s.detail.is_empty() && s.tip.is_some());
                    Some(ms)
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(controls(&st), [-20, 20]);
        st.homepod.preview(&Cmd::MusicOffset(40));
        assert_eq!(controls(&st), [20, 60, 0]);
        st.homepod.preview(&Cmd::MusicOffset(0));
        assert_eq!(controls(&st), [-20, 20]);
        assert!(st.homepod.streaming());
        assert_eq!(st.homepod.cfg.selected, ["1", "2"]);
    }

    #[test]
    fn airplay_lives_in_status_and_quick_settings_away_from_music() {
        let easel = Easel::new();
        let ctx = screen(1080.);
        let mut st = example();
        st.track = Some(crate::state::tests::track("player.exe", true));
        assert_eq!(st.pill(ctx.monitor), Pill::Media);
        let dimensions = size(&st, ctx, &PodPage::Main);
        let out = easel.draw(&st, ctx, dimensions, |ui| draw(ui, &PodPage::Main));
        assert_eq!(st.output_level(), (0.28, false));
        assert_eq!(out.spots.iter().filter(|s| matches!(s.act, Act::HomePod(Cmd::Select(_)))).count(), 2);
        assert_eq!(out.spots.iter().filter(|s| matches!(s.act, Act::HomePod(Cmd::Scene(_)))).count(), 4);
        for s in &out.spots {
            assert!(!s.label.is_empty());
            assert!(s.r.y >= 0. && s.r.bottom() <= dimensions.1 && s.r.x >= 0. && s.r.right() <= dimensions.0, "{}", s.label);
        }
        for wanted in [PodPage::Speakers, PodPage::Apps] {
            assert!(out.spots.iter().any(|s| matches!(&s.act,Act::Open(What::HomePod(p)) if p==&wanted)));
        }
        let status = bar::size(&st, &easel.gfx.shared, ctx, Island::Status);
        let tray = easel.draw(&st, ctx, status, |ui| bar::draw(ui, Island::Status));
        let spot = tray.spots.iter().find(|s| matches!(s.act, Act::Toggle(What::HomePod(PodPage::Main)))).unwrap();
        assert!(matches!(spot.alt, Act::HomePod(Cmd::Computer)));
        let quick = easel.draw(&st, ctx, quick::size(&st, ctx, Quick::Main), |ui| quick::draw(ui, Quick::Main));
        let cast = quick.spots.iter().find(|s| matches!(s.act, Act::Open(What::HomePod(PodPage::Main)))).unwrap();
        let slider = quick.spots.iter().find(|s| matches!(s.act, Act::Slide(Slide::Volume))).unwrap();
        let mixer = quick.spots.iter().find(|s| matches!(s.act, Act::Mixer)).unwrap();
        assert!(slider.r.right() <= cast.r.x && cast.r.right() <= mixer.r.x);
        assert_eq!(crate::overlay::panel_owner(&What::HomePod(PodPage::Main)), Some(Island::Status));
        assert!(out.spots.iter().any(|s| matches!(s.act, Act::Open(What::Quick(Quick::Main)))));
        assert!(!out.spots.iter().any(|s| matches!(s.act, Act::Open(What::Player) | Act::Media(_))));
        let pill = bar::size(&st, &easel.gfx.shared, ctx, Island::Pill);
        let ordinary = easel.draw(&st, ctx, pill, |ui| bar::draw(ui, Island::Pill));
        assert!(!ordinary.spots.iter().any(|s| matches!(s.act, Act::HomePod(_) | Act::Toggle(What::HomePod(_)) | Act::Open(What::HomePod(_)))));
    }

    #[test]
    fn status_icon_tracks_the_playing_output_even_with_saved_speakers() {
        let easel = Easel::new();
        let shape = |phase| {
            let mut st = example();
            st.homepod.phase = phase;
            let pixels = easel
                .gfx
                .offscreen(60, 68, 2., |p| {
                    let mut ui = Ui::new(p, &st, screen(1080.));
                    entry(&mut ui, rect(0., 0., 30., 34.), true);
                })
                .unwrap();
            pixels.chunks_exact(4).map(|px| px[3] > 127).collect::<Vec<_>>()
        };
        let pc = shape(Phase::Computer);
        let pod = shape(Phase::Playing);
        assert!(pc.iter().any(|v| *v) && pod.iter().any(|v| *v));
        assert!(pc != pod);
        assert!(pc == shape(Phase::Connecting));
        assert!(pc == shape(Phase::Failed(Failure::Offline)));
    }

    #[test]
    fn disabling_airplay_restores_the_original_volume_row() {
        let easel = Easel::new();
        let ctx = screen(1080.);
        let mut st = example();
        st.homepod.phase = Phase::Computer;
        let width = |st: &State| {
            let panel = easel.draw(st, ctx, quick::size(st, ctx, Quick::Main), |ui| quick::draw(ui, Quick::Main));
            let cast = panel.spots.iter().find(|s| matches!(s.act, Act::Open(What::HomePod(PodPage::Main))));
            assert_eq!(cast.is_some(), st.cfg.quick.homepod);
            if let Some(button) = cast {
                assert!(matches!(button.alt, Act::HomePod(Cmd::Select(_))));
            }
            panel.spots.iter().find(|s| matches!(s.act, Act::Slide(Slide::Volume))).unwrap().r.w
        };
        let active = width(&st);
        st.cfg.quick.homepod = false;
        assert_eq!(width(&st), active + 44.);
        let tray = easel.draw(&st, ctx, bar::size(&st, &easel.gfx.shared, ctx, Island::Status), |ui| bar::draw(ui, Island::Status));
        assert!(!tray.spots.iter().any(|s| matches!(s.act, Act::Toggle(What::HomePod(_)))));
    }

    #[test]
    fn route_picker_has_group_and_individual_members() {
        let st = example();
        let destinations = options(&st.homepod.cfg);
        assert_eq!(destinations.len(), 7);
        assert!(destinations.iter().any(|(r, _)| *r == Route::Speakers(vec!["1".into(), "2".into()])));
        assert!(destinations.iter().any(|(r, _)| *r == Route::Speakers(vec!["2".into()])));
    }
}
