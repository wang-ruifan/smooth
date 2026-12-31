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
    projects: HashMap<String, String>,
    archived: HashSet<String>,
    active: HashSet<String>,
}

fn history(home: &Path, now: i64, activity: &mut Activity) -> HashSet<String> {
    let mut active = HashSet::new();
    // 按对话索引定位最后一轮，忽略旧轮次残留的运行标记。
    let sql = c"SELECT t.thread_id, t.turn_id, lower(t.status), coalesce(t.completed_at,t.started_at)
        FROM thread_history_projection_state p CROSS JOIN thread_turns t ON t.thread_id=p.thread_id
        AND t.rollout_ordinal=(SELECT max(rollout_ordinal) FROM thread_turns WHERE thread_id=p.thread_id)";
    let Some(db) = Db::open(&home.join("thread_history_1.sqlite")) else { return active };
    let rows = db.rows(sql, 0).or_else(|| {
        db.rows(
            c"SELECT thread_id, turn_id, lower(status), coalesce(completed_at,started_at)
        FROM thread_turns GROUP BY thread_id HAVING max(rollout_ordinal) IS NOT NULL",
            0,
        )
    });
    for row in rows.into_iter().flatten() {
        let [id, turn, status, time] = row.as_slice() else { continue };
        let Ok(t) = time.parse::<i64>() else { continue };
        let at = if t < 100_000_000_000 { t * 1000 } else { t };
        if at <= 0 || at > (now + 1) * 1000 {
            continue;
        }
        let phase = match status.as_str() {
            "inprogress" | "in_progress" | "running" | "active" => {
                active.insert(id.clone());
                Phase::Working
            }
            "failed" | "error" => Phase::Failed,
            "completed" => Phase::Done,
            "interrupted" | "cancelled" | "canceled" | "aborted" | "stopped" => Phase::Idle,
            _ => continue,
        };
        activity.record(id, turn, at, phase);
    }
    active
}

impl Reader {
    fn discover(&mut self, home: &Path, active: &HashSet<String>, now: i64) {
        let sessions = home.join("sessions");
        let unindexed = !home.join("thread_history_1.sqlite").is_file();
        let mut dirs = vec![sessions.clone(), home.join("archived_sessions")];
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
                        || (unindexed && path.starts_with(&sessions))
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
        if let Some(db) = Db::open(&home.join("state_5.sqlite")) {
            let sql = c"SELECT t.id, coalesce(nullif(t.name,''),t.title), t.archived, p.name
                FROM threads t LEFT JOIN projects p ON p.id=t.project_id";
            if let Some(rows) = db.rows(sql, 0).or_else(|| db.rows(c"SELECT id,title,archived,'' FROM threads", 0)) {
                self.projects.clear();
                self.archived.clear();
                for row in rows {
                    let Ok([id, title, archived, project]) = <[String; 4]>::try_from(row) else { continue };
                    if archived == "1" {
                        self.archived.insert(id.clone());
                    }
                    if !project.trim().is_empty() {
                        self.projects.insert(id.clone(), project);
                    }
                    self.names.entry(id).or_insert(title);
                }
            }
        }
        self.active.clone_from(active);
        self.scan_at = now + 10;
    }

    pub fn snapshot(&mut self, home: &Path, hooks: Option<&Path>, now: i64) -> Snapshot {
        let day = Date::of(to_local(now));
        let mut activity = Activity::default();
        let active = history(home, now, &mut activity);
        if self.day != day {
            *self = Self { day, ..Default::default() };
        }
        let scan = now >= self.scan_at || now + 10 < self.scan_at || !active.is_subset(&self.active);
        if scan {
            self.discover(home, &active, now);
        }
        let mut sessions = HashMap::new();
        let mut live = HashMap::new();
        let archive = home.join("archived_sessions");
        for (path, log) in &mut self.logs {
            // 只对活跃对话加快刷新，其他文件随目录扫描更新。
            let refresh = scan || log.session.running(now * 1000) || active.contains(&log.session.id);
            let available = !refresh || log.update(path, day).is_ok();
            let s = &log.session;
            if !available && log.offset == 0 {
                continue;
            }
            if available && !path.starts_with(&archive) && !self.archived.contains(&s.id) {
                live.insert(s.id.as_str(), s);
            }
            // 归档移动期间，同一对话只计一次。
            let row = sessions.entry(s.id.as_str()).or_insert(s);
            if s.tokens > row.tokens {
                *row = s;
            }
        }
        activity.retain_live(&live);
        for s in live.values() {
            activity.session(s);
        }
        if let Some(json) = hooks.and_then(read) {
            activity.hooks(&json, &live, now * 1000);
        }
        let mut snapshot = activity.summary(now * 1000, &sessions, &self.names);
        for task in &mut snapshot.tasks {
            if let Some(project) = self.projects.get(&task.id) {
                task.project.clone_from(project);
            }
        }
        snapshot
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn pending_recovers_after_restart_and_tracks_answers_and_archiving() {
        let root = std::env::temp_dir().join(format!("smooth-pending-{}-{}", std::process::id(), crate::util::now()));
        let archive = root.join("archived_sessions");
        let sessions = root.join("sessions");
        fs::create_dir_all(&archive).unwrap();
        fs::create_dir_all(&sessions).unwrap();
        let id = "11111111-1111-1111-1111-111111111111";
        let path = sessions.join(format!("{id}.jsonl"));
        let now = crate::util::now();
        let start = now - 3 * 86400;
        fs::write(
            &path,
            format!(
                "{{\"timestamp\":{start},\"type\":\"event_msg\",\"payload\":{{\"type\":\"task_started\",\"turn_id\":\"t\"}}}}\n\
             {{\"timestamp\":{start},\"type\":\"response_item\",\"payload\":{{\"type\":\"function_call\",\"name\":\"request_user_input\",\"call_id\":\"a\"}}}}\n"
            ),
        )
        .unwrap();
        File::options().write(true).open(&path).unwrap().set_modified(UNIX_EPOCH + std::time::Duration::from_secs(start as u64)).unwrap();
        let first = Reader::default().snapshot(&root, None, now);
        assert_eq!(first.waiting(), 1);
        assert_eq!(first.tasks[0].since_ms, start * 1000);
        let mut reader = Reader::default();
        assert_eq!(reader.snapshot(&root, None, now), first);
        assert_eq!(reader.snapshot(&root, None, now + 86400), first);
        assert_eq!(reader.snapshot(&root, None, now), first);
        let append = |line: &str| writeln!(fs::OpenOptions::new().append(true).open(&path).unwrap(), "{line}").unwrap();
        append(&format!(r#"{{"timestamp":{now},"type":"response_item","payload":{{"type":"function_call_output","call_id":"a","output":"ok"}}}}"#));
        let next = reader.snapshot(&root, None, now + 1);
        assert_eq!((next.waiting(), next.phase), (0, Some(Phase::Working)));
        append(&format!(r#"{{"timestamp":{now},"type":"event_msg","payload":{{"type":"exec_approval_request","call_id":"b"}}}}"#));
        assert_eq!(reader.snapshot(&root, None, now + 2).waiting(), 1);
        let archived = archive.join(path.file_name().unwrap());
        fs::rename(&path, &archived).unwrap();
        assert!(reader.snapshot(&root, None, now + 3).tasks.is_empty());
        assert!(Reader::default().snapshot(&root, None, now + 4).tasks.is_empty());
        fs::remove_file(archived).unwrap();
        fs::remove_dir(archive).unwrap();
        fs::remove_dir(sessions).unwrap();
        fs::remove_dir(root).unwrap();
    }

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
