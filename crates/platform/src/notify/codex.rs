//! 核对 ChatGPT 的通知回执，优先在发送通知的实例中打开对话。
use super::Activation;
use crate::{util, wins};
use smooth_core::codex::{notification_id, notification_link, thread_link};
use smooth_core::date::Date;
use smooth_core::toast::CODEX;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::UI::WindowsAndMessaging::*;

struct Sent {
    id: String,
    pid: Option<u32>,
    log: File,
}

/// 读取桌面端日志名中线程标记前的进程号。
fn sender_pid(name: &str) -> Option<u32> {
    let (prefix, suffix) = name.strip_prefix("codex-desktop-")?.rsplit_once("-t")?;
    suffix.split_once('-')?.0.parse::<u32>().ok()?;
    prefix.rsplit_once('-')?.1.parse().ok().filter(|&pid| pid != 0)
}

/// 排除通知到达后复用进程号的程序。
fn original_sender(pid: Option<u32>, arrival_ms: i64, started: impl FnOnce(u32) -> Option<SystemTime>) -> Option<u32> {
    let pid = pid?;
    let start = started(pid)?.duration_since(UNIX_EPOCH).ok()?;
    (start.as_millis() as i64 <= arrival_ms).then_some(pid)
}

/// 按到达时间查找唯一的发送记录，避免用相同的标题猜对话。
fn find(root: &Path, arrival_ms: i64) -> Option<Sent> {
    let day = Date::of(arrival_ms / 1000);
    let millis = |time: SystemTime| time.duration_since(UNIX_EPOCH).ok().map(|d| d.as_millis() as i64);
    let mut found = None;
    let mut line = Vec::new();
    for offset in -1..=1 {
        let dir = root.join(day.add(offset).key().replace('-', "/"));
        let entries = match fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => return None,
        };
        for entry in entries {
            let entry = entry.ok()?;
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if !name.starts_with("codex-desktop-") || !name.ends_with(".log") {
                continue;
            }
            // 从文件句柄读取最新长度，目录缓存可能缺少刚写入的通知。
            let mut file = File::open(entry.path()).ok()?;
            let meta = file.metadata().ok()?;
            if meta.created().ok().and_then(millis).is_some_and(|t| t > arrival_ms + 1000) || meta.modified().ok().and_then(millis).is_some_and(|t| t < arrival_ms - 1000) {
                continue;
            }
            let mut reader = BufReader::new((&mut file).take(meta.len()));
            let mut matched = None;
            loop {
                line.clear();
                if reader.read_until(b'\n', &mut line).ok()? == 0 || !line.ends_with(b"\n") {
                    break;
                }
                let Ok(text) = std::str::from_utf8(&line) else { continue };
                if let Some(id) = notification_id(text.trim_end(), arrival_ms) {
                    if matched.is_some() || found.is_some() {
                        return None;
                    }
                    matched = Some(id.to_owned());
                }
            }
            if let Some(id) = matched {
                found = Some(Sent { id, pid: sender_pid(&name), log: file });
            }
        }
    }
    found
}

impl Sent {
    /// 只认本次点击后追加的同一条通知回执。
    fn received(&mut self, timeout: Duration) -> bool {
        let start = Instant::now();
        let mut reader = BufReader::new(&mut self.log);
        let mut line = Vec::new();
        loop {
            while reader.read_until(b'\n', &mut line).is_ok_and(|n| n > 0) && line.ends_with(b"\n") {
                let entry = std::str::from_utf8(&line).ok().and_then(|s| s.trim_end().get(24..));
                if entry.and_then(|s| s.strip_prefix(" info [desktop-notifications] notification click open notificationId=")) == Some(self.id.as_str()) {
                    return true;
                }
                line.clear();
            }
            let Some(left) = timeout.checked_sub(start.elapsed()) else { return false };
            std::thread::sleep(left.min(Duration::from_millis(50)));
        }
    }
}

/// 只选用当前桌面上属于 ChatGPT 的主窗口，包含最小化和隐藏的窗口。
fn instances() -> Vec<u32> {
    let mut pids = Vec::new();
    for h in wins::all().into_iter().filter(|&h| wins::class(h) == "Chrome_WidgetWin_1") {
        let pid = wins::pid(h);
        if !pids.contains(&pid) && wins::process_aumid(pid).is_some_and(|app| app.eq_ignore_ascii_case(CODEX)) {
            pids.push(pid);
        }
    }
    pids
}

/// 按进程号查找 Electron 接收启动参数的窗口，跳过同名的无标题窗口。
fn receiver(pid: u32) -> Option<HWND> {
    let mut after = None;
    while let Ok(h) = unsafe { FindWindowExW(Some(HWND_MESSAGE), after, w!("Chrome_MessageWindow"), None) } {
        if wins::pid(h) == pid && !wins::title(util::id(h)).is_empty() {
            return Some(h);
        }
        after = Some(h);
    }
    None
}

/// 直接把已校验的本机对话链接交给原实例。
fn navigate(pid: u32, url: &str) -> bool {
    let Some(h) = receiver(pid) else { return false };
    let Some(exe) = util::process_path(pid) else { return false };
    let Some(dir) = Path::new(&exe).parent().and_then(Path::to_str) else { return false };
    let mut payload: Vec<u16> = format!("START\0{dir}\0\"{exe}\" \"{url}\"\0").encode_utf16().collect();
    let data = COPYDATASTRUCT { dwData: 0, cbData: size_of_val(payload.as_slice()) as u32, lpData: payload.as_mut_ptr().cast() };
    if !wins::process_aumid(pid).is_some_and(|app| app.eq_ignore_ascii_case(CODEX)) || wins::pid(h) != pid {
        return false;
    }
    let mut accepted = 0;
    unsafe {
        let _ = AllowSetForegroundWindow(pid);
        SendMessageTimeoutW(h, WM_COPYDATA, WPARAM(0), LPARAM(&data as *const _ as isize), SMTO_ABORTIFHUNG | SMTO_ERRORONEXIT, 1500, Some(&mut accepted)).0 != 0 && accepted != 0
    }
}

/// 复用原实例或重启后的唯一实例，全部退出才交给系统启动。
fn route(sender: Option<u32>, running: &[u32], url: &str, contact: impl FnOnce(u32, &str) -> bool, launch: impl FnOnce(&str) -> bool) -> bool {
    match (sender, running) {
        (Some(pid), _) => contact(pid, url),
        (None, [pid]) => contact(*pid, url),
        (None, []) => launch(url),
        _ => false,
    }
}

pub(super) fn open_thread(sender: Option<u32>, url: &str, launch: impl FnOnce(&str) -> bool) -> bool {
    let Some(link) = url.strip_prefix("codex://threads/").and_then(thread_link) else { return false };
    let running = if sender.is_none() { instances() } else { Vec::new() };
    route(sender, &running, &link, navigate, launch)
}

pub(super) fn activate(arrival_ms: i64, send: impl FnOnce() -> bool, current: impl FnOnce() -> bool, open: impl FnOnce(&str) -> bool) -> Activation {
    let root = std::env::var_os("LOCALAPPDATA").map(|p| PathBuf::from(p).join(r"Packages\OpenAI.Codex_2p2nqsd0c76g0\LocalCache\Local\Codex\Logs"));
    let target = root.and_then(|dir| find(&dir, arrival_ms));
    let retry = |pid, url: &str| open_thread(original_sender(pid, arrival_ms, util::started), url, open);
    deliver(target, send, current, retry, Duration::from_millis(900))
}

fn deliver(target: Option<Sent>, send: impl FnOnce() -> bool, current: impl FnOnce() -> bool, retry: impl FnOnce(Option<u32>, &str) -> bool, timeout: Duration) -> Activation {
    use Activation::*;
    let Some(mut target) = target else {
        send();
        return Unavailable;
    };
    let watching = target.log.seek(SeekFrom::End(0)).is_ok();
    if send() && watching && target.received(timeout) {
        return Delivered;
    }
    if notification_link(&target.id).as_deref().is_some_and(|url| current() && retry(target.pid, url)) {
        Delivered
    } else {
        Unavailable
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::os::windows::fs::FileTimesExt;
    use Activation::*;

    #[test]
    fn codex_sender_requires_the_original_process_lifetime() {
        let pid = sender_pid("codex-desktop-12345678-0000-4000-8000-000000000001-42-t0-i1-081419-0.log");
        assert_eq!(pid, Some(42));
        assert_eq!(sender_pid("codex-desktop-42-test.log"), None);
        assert_eq!(sender_pid("codex-desktop-test-0-t0-i1-081419-0.log"), None);
        let started = |_| Some(UNIX_EPOCH + Duration::from_millis(500));
        assert_eq!(original_sender(pid, 500, started), Some(42));
        assert_eq!(original_sender(pid, 499, started), None);
        assert_eq!(original_sender(pid, 501, |_| None), None);
    }

    #[test]
    fn codex_live_sender_never_launches_another_window() {
        let url = "codex://threads/12345678-0000-4000-8000-000000000001";
        let never = |_: &str| -> bool { panic!("已有窗口时禁止启动新实例") };
        let original = |pid, link: &str| pid == 42 && link == url;
        assert!(route(Some(42), &[51, 42], url, original, never));
        assert!(route(Some(42), &[], url, original, never));
        assert!(!route(Some(42), &[51], url, |_, _| false, never));
        assert!(route(None, &[42], url, original, never));
        assert!(!route(None, &[51, 42], url, |_, _| panic!("禁止猜测窗口"), never));
        assert!(route(None, &[], url, |_, _| panic!("没有接收窗口"), |link| link == url));
    }

    #[test]
    #[ignore = "需要仅打开一个 ChatGPT 实例，使用当前 Codex 对话验证原窗口跳转"]
    fn codex_routes_current_thread_to_the_running_desktop() {
        let thread = std::env::var("CODEX_THREAD_ID").unwrap();
        let id = format!(r#"turn-["account","user","local","{thread}","turn-id"]"#);
        let url = notification_link(&id).unwrap();
        let before = instances();
        assert_eq!(before.len(), 1);
        assert!(open_thread(Some(before[0]), &url, |_| panic!("禁止启动新实例")));
        std::thread::sleep(Duration::from_secs(2));
        assert_eq!(instances(), before);
    }

    #[test]
    fn codex_old_notification_opens_original_thread_only_when_unanswered() {
        let root = std::env::temp_dir().join(format!("smooth-codex-click-{}", std::process::id()));
        let dir = root.join("2026/01/01");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("codex-desktop-test-42-t0-i1-000000-0.log");
        let thread = "12345678-0000-4000-8000-000000000001";
        let id = format!(r#"turn-["account","user","local","{thread}","turn-id"]"#);
        let sent = format!("2026-01-01T00:00:00.120Z info [desktop-notifications] show notification actionCount=0 kind=turn-complete notificationId={id}\n");
        let receipt = format!("2026-01-01T00:00:01.000Z info [desktop-notifications] notification click open notificationId={id}\r\n");
        let at = Date::new(2026, 1, 1).at(0) * 1000 + 151;
        let mut log = File::create(&path).unwrap();
        log.set_times(fs::FileTimes::new().set_created(UNIX_EPOCH + Duration::from_millis(at as u64))).unwrap();
        write!(log, "{sent}{receipt}").unwrap();
        let target = || find(&root, at);
        assert_eq!(target().as_ref().map(|t| &t.id), Some(&id));
        let never = |_: Option<u32>, _: &str| -> bool { panic!("禁止重复或猜测跳转") };
        let send = || {
            write!(log, "{}", receipt.replace("turn-id", "other-turn")).unwrap();
            true
        };
        let url = format!("codex://threads/{thread}");
        assert_eq!(deliver(target(), send, || true, |pid, link| pid == Some(42) && link == url, Duration::ZERO), Delivered);
        assert_eq!(deliver(target(), || true, || true, |_, _| false, Duration::ZERO), Unavailable);
        assert_eq!(deliver(target(), || true, || false, never, Duration::ZERO), Unavailable);
        assert_eq!(deliver(target(), || false, || false, never, Duration::ZERO), Unavailable);
        let send = || {
            write!(log, "{receipt}").unwrap();
            true
        };
        assert_eq!(deliver(target(), send, || panic!("已收到回执"), never, Duration::ZERO), Delivered);
        write!(log, "{}", sent.replace(".120Z", ".140Z").replace(thread, "12345678-0000-4000-8000-000000000002")).unwrap();
        assert!(target().is_none());
        let mut sent_native = false;
        let send = || {
            sent_native = true;
            true
        };
        assert_eq!(deliver(target(), send, || true, never, Duration::ZERO), Unavailable);
        assert!(sent_native);
        drop(log);
        fs::remove_file(path).unwrap();
        fs::remove_dir(dir).unwrap();
        fs::remove_dir(root.join("2026/01")).unwrap();
        fs::remove_dir(root.join("2026")).unwrap();
        fs::remove_dir(root).unwrap();
    }
}
