//! 核对 ChatGPT 桌面端的通知回调，失效时打开原对话。
use super::Activation;
use smooth_core::codex::{notification_id, notification_link};
use smooth_core::date::Date;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

struct Sent {
    id: String,
    log: File,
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
                found = Some(Sent { id, log: file });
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

pub(super) fn activate(arrival_ms: i64, send: impl FnOnce() -> bool, open: impl FnOnce(&str) -> bool) -> Activation {
    let root = std::env::var_os("LOCALAPPDATA").map(|p| PathBuf::from(p).join(r"Packages\OpenAI.Codex_2p2nqsd0c76g0\LocalCache\Local\Codex\Logs"));
    let target = root.and_then(|dir| find(&dir, arrival_ms));
    deliver(target, send, open, Duration::from_millis(900))
}

fn deliver(target: Option<Sent>, send: impl FnOnce() -> bool, open: impl FnOnce(&str) -> bool, timeout: Duration) -> Activation {
    use Activation::*;
    let Some(mut target) = target else {
        send();
        return Unavailable;
    };
    let watching = target.log.seek(SeekFrom::End(0)).is_ok();
    if send() && watching && target.received(timeout) {
        return Delivered;
    }
    if notification_link(&target.id).as_deref().is_some_and(open) {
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
    fn codex_old_notification_opens_original_thread_only_when_unanswered() {
        let root = std::env::temp_dir().join(format!("smooth-codex-click-{}", std::process::id()));
        let dir = root.join("2026/01/01");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("codex-desktop-test.log");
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
        let never = |_: &str| -> bool { panic!("禁止重复或猜测跳转") };
        let send = || {
            write!(log, "{}", receipt.replace("turn-id", "other-turn")).unwrap();
            true
        };
        let url = format!("codex://threads/{thread}");
        assert_eq!(deliver(target(), send, |link| link == url, Duration::ZERO), Delivered);
        assert_eq!(deliver(target(), || true, |_| false, Duration::ZERO), Unavailable);
        let send = || {
            write!(log, "{receipt}").unwrap();
            true
        };
        assert_eq!(deliver(target(), send, never, Duration::ZERO), Delivered);
        write!(log, "{}", sent.replace(".120Z", ".140Z").replace(thread, "12345678-0000-4000-8000-000000000002")).unwrap();
        assert!(target().is_none());
        let mut sent_native = false;
        let send = || {
            sent_native = true;
            true
        };
        assert_eq!(deliver(target(), send, never, Duration::ZERO), Unavailable);
        assert!(sent_native);
        drop(log);
        fs::remove_file(path).unwrap();
        fs::remove_dir(dir).unwrap();
        fs::remove_dir(root.join("2026/01")).unwrap();
        fs::remove_dir(root.join("2026")).unwrap();
        fs::remove_dir(root).unwrap();
    }
}
