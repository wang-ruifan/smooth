//! 增量读取 Codex 本地会话，按本地日期统计用量。
use crate::sqlite::Db;
use crate::util::{read, to_local};
use smooth_core::agents::Phase;
use smooth_core::codex::{titles, Activity, Session, Snapshot};
use smooth_core::date::Date;
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Default)]
struct Log {
    offset: u64,
    modified: Option<SystemTime>,
    session: Session,
}

impl Log {
    fn update(&mut self, path: &Path, day: Date) -> io::Result<()> {
        let mut file = File::open(path)?;
        let meta = file.metadata()?;
        let modified = meta.modified().ok();
        if meta.len() == self.offset && modified == self.modified {
            return Ok(());
        }
        if meta.len() <= self.offset {
            *self = Log::default();
        }
        if self.session.id.is_empty() {
            let stem = path.file_stem().unwrap_or_default().to_string_lossy();
            self.session.id = stem.get(stem.len().saturating_sub(36)..).unwrap_or(&stem).into();
        }
        file.seek(SeekFrom::Start(self.offset))?;
        let mut reader = BufReader::with_capacity(64 * 1024, file.take(meta.len() - self.offset));
        let mut line = Vec::new();
        loop {
            line.clear();
            let n = reader.read_until(b'\n', &mut line)?;
            // 留下尚未写完的行，下一轮从行首继续。
            if line.last() != Some(&b'\n') {
                break;
            }
            if let Ok(text) = std::str::from_utf8(&line) {
                self.session.line(text, |at| Date::of(to_local(at)) == day);
            }
            self.offset += n as u64;
        }
        self.modified = modified;
        Ok(())
    }
}

#[derive(Default)]
pub struct Reader {
    day: Date,
    scan_at: i64,
    logs: HashMap<PathBuf, Log>,
    names: HashMap<String, String>,
}

fn history(home: &Path, now: i64, activity: &mut Activity) -> HashSet<String> {
    let mut active = HashSet::new();
    let sql = c"SELECT thread_id, lower(status),
        max(coalesce(started_at,0), coalesce(completed_at,0)) AS stamp
        FROM thread_turns WHERE stamp >= ?1 * 1000 OR (stamp < 100000000000 AND stamp >= ?1)";
    if let Some(rows) = Db::open(&home.join("thread_history_1.sqlite")).and_then(|db| db.rows(sql, now - 600)) {
        for row in rows {
            let [id, status, time] = row.as_slice() else { continue };
            let Ok(t) = time.parse::<i64>() else { continue };
            let phase = match status.as_str() {
                "inprogress" | "in_progress" | "running" | "active" => {
                    active.insert(id.clone());
                    Phase::Working
                }
                "failed" | "error" => Phase::Failed,
                _ => Phase::Idle,
            };
            activity.record(id, if t < 100_000_000_000 { t * 1000 } else { t }, phase);
        }
    }
    active
}

impl Reader {
    fn discover(&mut self, home: &Path, active: &HashSet<String>, now: i64) {
        let mut dirs = vec![home.join("sessions"), home.join("archived_sessions")];
        let mut found = HashSet::new();
        while let Some(dir) = dirs.pop() {
            for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
                let Ok(kind) = entry.file_type() else { continue };
                let path = entry.path();
                if kind.is_dir() {
                    dirs.push(path);
                } else if kind.is_file() && path.extension().is_some_and(|ext| ext == "jsonl") {
                    let stamp = entry.metadata().ok().and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(UNIX_EPOCH).ok());
                    if self.logs.contains_key(&path)
                        || stamp.is_none_or(|t| Date::of(to_local(t.as_secs() as i64)) >= self.day.add(-1))
                        || active.iter().any(|id| path.file_stem().is_some_and(|s| s.to_string_lossy().ends_with(id)))
                    {
                        found.insert(path);
                    }
                }
            }
        }
        self.logs.retain(|path, _| found.contains(path));
        for path in found {
            self.logs.entry(path).or_default();
        }
        self.names = read(home.join("session_index.jsonl")).map_or_else(HashMap::new, |s| titles(&s));
        if let Some(rows) = Db::open(&home.join("state_5.sqlite")).and_then(|db| db.rows(c"SELECT id, title FROM threads WHERE updated_at >= ?1 AND title <> ''", now - 2 * 86400)) {
            for row in rows {
                if let Ok([id, title]) = <[String; 2]>::try_from(row) {
                    self.names.entry(id).or_insert(title);
                }
            }
        }
        self.scan_at = now + 10;
    }

    pub fn snapshot(&mut self, home: &Path, hooks: Option<&Path>, now: i64) -> Snapshot {
        let day = Date::of(to_local(now));
        let mut activity = Activity::default();
        let active = history(home, now, &mut activity);
        if self.day != day {
            *self = Self { day, ..Default::default() };
        }
        let scan = now >= self.scan_at || now + 10 < self.scan_at || active.iter().any(|id| !self.logs.values().any(|log| log.session.id == *id));
        if scan {
            self.discover(home, &active, now);
        }
        let mut sessions = HashMap::new();
        for (path, log) in &mut self.logs {
            // 只对活跃对话加快刷新，其他文件随目录扫描更新。
            let refresh = scan || log.session.running(now * 1000) || active.contains(&log.session.id);
            if refresh && log.update(path, day).is_err() && log.offset == 0 {
                continue;
            }
            let s = &log.session;
            activity.session(s);
            // 归档移动期间，同一对话只计一次。
            let row = sessions.entry(s.id.as_str()).or_insert(s);
            if s.tokens > row.tokens {
                *row = s;
            }
        }
        if let Some(json) = hooks.and_then(read) {
            activity.hooks(&json, &sessions, now * 1000);
        }
        activity.summary(now * 1000, &sessions, &self.names)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn codex_reads_only_complete_records_and_follows_archives() {
        let root = std::env::temp_dir().join(format!("smooth-codex-{}-{}", std::process::id(), crate::util::now()));
        let archive = root.join("archived_sessions");
        let sessions = root.join("sessions");
        fs::create_dir_all(&archive).unwrap();
        fs::create_dir_all(&sessions).unwrap();
        let now = crate::util::now();
        let path = sessions.join("test.jsonl");
        let usage = |n: u64| {
            r#"{"timestamp":TIME,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"total_tokens":COUNT}}}}"#
                .replace("TIME", &now.to_string()).replace("COUNT", &n.to_string())
        };
        let mut reader = Reader::default();
        fs::write(&path, format!("{}\n{}", usage(12), &usage(40)[..20])).unwrap();
        assert_eq!(reader.snapshot(&root, None, now).tokens, Some(12));
        let mut file = fs::OpenOptions::new().append(true).open(&path).unwrap();
        writeln!(file, "{}", &usage(40)[20..]).unwrap();
        drop(file);
        reader.scan_at = 0;
        assert_eq!(reader.snapshot(&root, None, now).tokens, Some(40));
        let archived = archive.join("test.jsonl");
        fs::rename(&path, &archived).unwrap();
        reader.scan_at = 0;
        assert_eq!(reader.snapshot(&root, None, now).tokens, Some(40));
        fs::write(&archived, format!("{}\n", usage(7))).unwrap();
        reader.scan_at = 0;
        assert_eq!(reader.snapshot(&root, None, now).tokens, Some(7));
        assert_eq!(reader.snapshot(&root, None, now + 86400 * 2).tokens, None);
        fs::remove_file(archived).unwrap();
        fs::remove_dir(archive).unwrap();
        fs::remove_dir(sessions).unwrap();
        fs::remove_dir(root).unwrap();
    }
}
