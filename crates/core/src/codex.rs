//! 汇总本地 Codex 对话的任务状态和当日用量。
use crate::agents::Phase;
use crate::usage::moment;
use serde_json::Value;
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

const STALE_MS: i64 = 600_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chat {
    pub title: String,
    pub tokens: u64,
    pub last_active: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Task {
    pub id: String,
    pub title: String,
    pub project: String,
    pub phase: Phase,
    pub since_ms: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub phase: Option<Phase>,
    pub count: usize,
    pub tokens: Option<u64>,
    pub tasks: Vec<Task>,
    pub top: Vec<Chat>,
    pub recent: Vec<Chat>,
}

impl Snapshot {
    pub fn waiting(&self) -> usize {
        self.tasks.iter().take_while(|task| task.phase != Phase::Working).count()
    }
}

pub fn titles(index: &str) -> HashMap<String, String> {
    index
        .lines()
        .filter_map(|line| {
            let v: Value = serde_json::from_str(line).ok()?;
            Some((v["id"].as_str()?.into(), v["thread_name"].as_str()?.into()))
        })
        .collect()
}

#[derive(Clone, Debug, Default)]
pub struct Session {
    pub id: String,
    pub tokens: Option<u64>,
    previous: Option<(Option<u64>, Option<u64>)>,
    total: Option<u64>,
    last_usage_ms: i64,
    activity: Option<(i64, Phase)>,
    turn: String,
    automatic: bool,
    started: i64,
    seen: HashSet<String>,
    questions: HashMap<(String, usize), i64>,
    approvals: HashMap<String, i64>,
}

fn string<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn millis(v: &Value) -> Option<i64> {
    let seconds = moment(v)?;
    let mut ms = 0;
    if let Some(fraction) = v.as_str().and_then(|s| s.get(19..)).and_then(|s| s.strip_prefix('.')) {
        for (d, factor) in fraction.bytes().take_while(u8::is_ascii_digit).zip([100, 10, 1]) {
            ms += i64::from(d - b'0') * factor;
        }
    }
    Some(seconds * 1000 + ms)
}

/// 只匹配 Windows 收到通知前 250 毫秒内的桌面端发送记录。
pub fn notification_id(line: &str, arrival_ms: i64) -> Option<&str> {
    let (time, record) = line.split_once(" info [desktop-notifications] show notification ")?;
    if time.len() != 24 || !time.ends_with('Z') {
        return None;
    }
    let sent = millis(&Value::from(time))?;
    if !(0..=250).contains(&arrival_ms.checked_sub(sent)?) {
        return None;
    }
    Some(record.split_once(" notificationId=")?.1)
}

/// 从本机通知标识中提取对话编号，跳过账号、轮次和操作参数。
pub fn notification_link(id: &str) -> Option<String> {
    let (kind, data) = id.split_at(id.find('[')?);
    if !matches!(kind, "turn-" | "ready-" | "async-question-" | "question-" | "approval-") {
        return None;
    }
    let fields: Vec<String> = serde_json::from_str(data).ok()?;
    let [_, _, host, thread, _, ..] = fields.as_slice() else { return None };
    if host != "local" {
        return None;
    }
    thread_link(thread)
}

/// 只为完整的对话编号生成链接。
pub fn thread_link(thread: &str) -> Option<String> {
    let uuid = thread.len() == 36
        && thread.bytes().enumerate().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => c == b'-',
            _ => c.is_ascii_hexdigit(),
        });
    uuid.then(|| format!("codex://threads/{thread}"))
}

impl Session {
    pub fn running(&self, now: i64) -> bool {
        self.activity.is_some_and(|(at, phase)| phase == Phase::Working && (now - at <= STALE_MS || !self.questions.is_empty() || !self.approvals.is_empty()))
    }

    fn usage(&mut self, info: &Value, today: bool, at: i64) {
        let tokens = |key| {
            let usage = info.get(key)?;
            let n = usage.get("total_tokens").or_else(|| usage.get("totalTokens"))?;
            n.as_u64().or_else(|| n.as_str()?.parse().ok())
        };
        let pair = (tokens("total_token_usage"), tokens("last_token_usage"));
        if pair == (None, None) {
            return;
        }
        // 优先使用单次用量，只有累计值时才计算差额。
        let delta = if self.previous == Some(pair) {
            0
        } else {
            pair.1.unwrap_or_else(|| {
                let total = pair.0.unwrap_or_default();
                total.checked_sub(self.total.unwrap_or_default()).unwrap_or(total)
            })
        };
        self.previous = Some(pair);
        self.total = pair.0.or(self.total);
        if today {
            self.tokens = Some(self.tokens.unwrap_or_default().saturating_add(delta));
            if delta > 0 {
                self.last_usage_ms = self.last_usage_ms.max(at);
            }
        }
    }

    pub fn line(&mut self, line: &str, today: impl FnOnce(i64) -> bool) {
        // 跳过消息正文、图片和普通工具输出。
        let head = line.get(..200).unwrap_or(line);
        if !head.contains("event_msg")
            && !head.contains("token_count")
            && !head.contains("session_meta")
            && !head.contains("turn_context")
            && !(head.contains("response_item") && (!self.questions.is_empty() || line.contains("request_user_input") || line.contains("AskUserQuestion") || !self.approvals.is_empty()))
        {
            return;
        }
        let Ok(v) = serde_json::from_str::<Value>(line) else { return };
        let p = &v["payload"];
        let kind = string(&v, "type");
        if kind == "session_meta" {
            if let Some(id) = p["id"].as_str().filter(|s| !s.is_empty()) {
                self.id = id.into();
            }
            return;
        }
        let Some(at) = millis(&v["timestamp"]).filter(|&at| at > 0) else { return };
        let event = string(p, "type");
        let turn = string(p, "turn_id");
        let start = matches!(event, "task_started" | "turn_started");
        if event != "token_count" && (at < self.started || (!start && !turn.is_empty() && !self.turn.is_empty() && turn != self.turn)) {
            return;
        }
        if kind == "turn_context" {
            if !turn.is_empty() {
                self.turn = turn.into();
            }
            self.automatic = string(p, "approvals_reviewer") == "auto_review";
            return;
        }
        if kind == "response_item" {
            if self.activity.is_some_and(|(_, phase)| phase == Phase::Working) && self.input(p, event, at) {
                self.activity = Some((at, Phase::Working));
            }
            return;
        }
        if !matches!(kind, "event_msg" | "") {
            return;
        }
        match event {
            "token_count" => {
                self.usage(&p["info"], today(at / 1000), at);
                if let Some((last, Phase::Working)) = &mut self.activity {
                    *last = (*last).max(at);
                }
            }
            "task_started" | "turn_started" => {
                if (!turn.is_empty() && turn == self.turn && self.activity.is_some()) || (turn.is_empty() && self.started == at) {
                    return;
                }
                self.turn = turn.into();
                self.started = at;
                self.seen.clear();
                self.approvals.clear();
                self.automatic = false;
                self.questions.clear();
                self.activity = Some((at, Phase::Working));
            }
            "exec_approval_request" | "apply_patch_approval_request" | "request_permissions" if !self.automatic && self.activity.is_some_and(|(_, p)| p == Phase::Working) => {
                let id = string(p, "call_id");
                if id.is_empty() || self.seen.insert(id.into()) {
                    self.approvals.entry(id.into()).or_insert(at);
                }
            }
            "exec_command_begin" | "patch_apply_begin" | "exec_approval_response" | "apply_patch_approval_response" | "request_permissions_response" => {
                if self.resolve(string(p, "call_id")) {
                    self.activity = Some((at, Phase::Working));
                }
            }
            "task_complete" | "task_completed" | "turn_complete" | "turn_completed" | "turn_aborted" | "turn_cancelled" | "turn_canceled" | "turn_stopped" | "task_failed" | "turn_failed"
            | "task_cancelled" | "task_canceled" | "task_aborted" | "turn_interrupted" | "task_error" | "turn_error" => {
                self.approvals.clear();
                self.questions.clear();
                let phase = if event.ends_with("failed") || event.ends_with("error") {
                    Phase::Failed
                } else if event.contains("complete") {
                    Phase::Done
                } else {
                    Phase::Idle
                };
                self.activity = Some((at, phase));
            }
            _ => {}
        }
    }

    fn resolve(&mut self, id: &str) -> bool {
        self.approvals.remove(id).is_some() || self.approvals.remove("").is_some()
    }

    fn input(&mut self, p: &Value, event: &str, at: i64) -> bool {
        let id = string(p, "call_id");
        match event {
            "function_call" | "custom_tool_call" if !id.is_empty() => {
                let name = string(p, "name");
                if !name.ends_with("request_user_input") && !name.ends_with("request_user_input_async") && name != "AskUserQuestion" {
                    return false;
                }
                if !self.seen.insert(id.into()) {
                    return false;
                }
                let args = p.get("arguments").or_else(|| p.get("input")).and_then(Value::as_str).and_then(|s| serde_json::from_str::<Value>(s).ok());
                let n = args.as_ref().and_then(|a| a["questions"].as_array()).map_or(1, Vec::len).clamp(1, 128);
                self.questions.extend((0..n).map(|i| ((id.into(), i), at)));
                true
            }
            "function_call_output" | "custom_tool_call_output" => {
                if !self.questions.keys().any(|q| q.0 == id) {
                    return !id.is_empty() && self.approvals.remove(id).is_some();
                }
                // 保留异步提问，直到收到用户的逐项回复。
                if !serde_json::from_str::<Value>(string(p, "output")).is_ok_and(|o| o["accepted"] == true) {
                    self.questions.retain(|q, _| q.0 != id);
                }
                true
            }
            "message" if string(p, "role") == "user" && !self.questions.is_empty() => {
                let before = self.questions.len();
                for part in p["content"].as_array().into_iter().flatten() {
                    let Some((_, text)) = string(part, "text").split_once("<send_user_message_question_reply>") else { continue };
                    let Some((text, _)) = text.split_once("</send_user_message_question_reply>") else { continue };
                    let Ok(items) = serde_json::from_str::<Vec<Value>>(text) else { continue };
                    for item in items {
                        if let Ok((_, call, index)) = serde_json::from_str::<(String, String, usize)>(string(&item, "questionItemId")) {
                            self.questions.remove(&(call, index));
                        }
                    }
                }
                before != self.questions.len()
            }
            _ => false,
        }
    }
}

struct Signal {
    at: i64,
    since: i64,
    phase: Phase,
    turn: String,
}

#[derive(Default)]
pub struct Activity {
    latest: HashMap<String, Signal>,
    open: HashSet<(String, String)>,
}

impl Activity {
    pub fn retain_live(&mut self, sessions: &HashMap<&str, &Session>) {
        self.latest.retain(|id, _| sessions.contains_key(id.as_str()));
    }

    pub fn record(&mut self, id: &str, turn: &str, at: i64, phase: Phase) {
        if phase == Phase::Working {
            self.open.insert((id.into(), turn.into()));
        }
        self.latest.insert(id.into(), Signal { at, since: at, phase, turn: turn.into() });
    }

    pub fn session(&mut self, s: &Session) {
        let Some((at, phase)) = s.activity else { return };
        if let Some(db) = self.latest.get(&s.id) {
            if db.turn == s.turn {
                if db.phase != Phase::Working {
                    return;
                }
            } else if db.at >= s.started {
                return;
            }
        }
        let (since, phase) = s
            .questions
            .values()
            .map(|&t| (t, Phase::Question))
            .chain(s.approvals.values().map(|&t| (t, Phase::Approval)))
            .min_by_key(|&(t, p)| (t, p == Phase::Question))
            .unwrap_or((if phase == Phase::Working { s.started } else { at }, phase));
        self.latest.insert(s.id.clone(), Signal { at: at.max(since), since, phase, turn: s.turn.clone() });
    }

    pub fn hooks(&mut self, json: &str, sessions: &HashMap<&str, &Session>, now: i64) {
        let Ok(Value::Object(hooks)) = serde_json::from_str(json) else { return };
        for (id, hook) in hooks {
            if !sessions.contains_key(id.as_str()) {
                continue;
            }
            let Some(at) = millis(&hook["updatedAt"]) else { continue };
            let phase = match hook["state"].as_u64() {
                Some(2) => Phase::Idle,
                Some(3) => Phase::Working,
                Some(4) => Phase::Approval,
                Some(5) => Phase::Question,
                _ => continue,
            };
            let turn = string(&hook, "turnId");
            let local = self.latest.get(&id);
            let same = local.is_some_and(|s| !turn.is_empty() && s.turn == turn);
            if at <= 0 || at > now + 1000 || (now - at > STALE_MS && !(same && matches!(phase, Phase::Approval | Phase::Question) && self.open.contains(&(id.clone(), turn.into())))) {
                continue;
            }
            if let Some(s) = local {
                if (!turn.is_empty() && !s.turn.is_empty() && !same)
                    || s.at > at
                    || matches!(s.phase, Phase::Idle | Phase::Done | Phase::Failed)
                    || (matches!(s.phase, Phase::Question | Phase::Approval) && phase != Phase::Idle)
                {
                    continue;
                }
            }
            if phase == Phase::Approval
                && sessions.get(id.as_str()).is_some_and(|s| s.automatic && !turn.is_empty() && s.turn == turn)
                && hook["pendingApprovals"].as_array().is_some_and(|a| {
                    !a.is_empty()
                        && a.iter().all(|k| {
                            let tool = k.as_str().unwrap_or_default().split(':').next().unwrap_or_default().rsplit('.').next();
                            matches!(tool, Some("Bash" | "exec_command" | "write_stdin"))
                        })
                })
            {
                continue;
            }
            let since = local.filter(|s| s.phase == phase).map_or(at, |s| s.since);
            self.latest.insert(id, Signal { at, since, phase, turn: turn.into() });
        }
    }

    pub fn summary(&self, now: i64, sessions: &HashMap<&str, &Session>, titles: &HashMap<String, String>) -> Snapshot {
        let mut out = Snapshot { phase: (!self.latest.is_empty() || !sessions.is_empty()).then_some(Phase::Idle), ..Default::default() };
        let title = |id: &str| {
            titles.get(id).map(|s| s.trim()).filter(|s| !s.is_empty()).map_or_else(
                || format!("…{}", id.chars().skip(id.chars().count().saturating_sub(8)).collect::<String>()),
                |s| s.chars().take(128).collect::<String>().split_whitespace().collect::<Vec<_>>().join(" "),
            )
        };
        for (id, signal) in &self.latest {
            let phase = signal.phase;
            if signal.at > now + 1000 || (now - signal.at > STALE_MS && !matches!(phase, Phase::Question | Phase::Approval)) {
                continue;
            }
            if phase == Phase::Failed {
                out.phase = Some(phase);
            } else if matches!(phase, Phase::Approval | Phase::Question | Phase::Working) && thread_link(id).is_some() {
                out.tasks.push(Task { id: id.clone(), title: title(id), project: String::new(), phase, since_ms: signal.since });
            }
        }
        out.tasks.sort_unstable_by(|a, b| (a.phase == Phase::Working, a.since_ms, &a.id).cmp(&(b.phase == Phase::Working, b.since_ms, &b.id)));
        if let Some(first) = out.tasks.first() {
            out.phase = Some(first.phase);
            out.count = if first.phase == Phase::Working { out.tasks.len() } else { out.waiting() };
        }
        let mut rows = Vec::new();
        for (&id, s) in sessions {
            if let Some(tokens) = s.tokens {
                out.tokens = Some(out.tokens.unwrap_or_default().saturating_add(tokens));
                if tokens > 0 {
                    let at = s.activity.map_or(s.last_usage_ms, |(at, _)| at.max(s.last_usage_ms));
                    rows.push((id, tokens, at));
                }
            }
        }
        let chat = |&(id, tokens, at): &(&str, u64, i64)| Chat { title: title(id), tokens, last_active: at / 1000 };
        // 分别从全部对话选取前五条。
        rows.sort_unstable_by_key(|&(id, n, _)| (Reverse(n), id));
        out.top = rows.iter().take(5).map(chat).collect();
        rows.sort_unstable_by_key(|&(id, n, at)| (Reverse(at), Reverse(n), id));
        out.recent = rows.iter().take(5).map(chat).collect();
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn notification_links_only_use_local_thread_ids() {
        let thread = "12345678-0000-4000-8000-000000000001";
        let id = format!(r#"async-question-["account","user","local","{thread}","turn","request"]"#);
        let link = format!("codex://threads/{thread}");
        assert_eq!(thread_link(thread), Some(link.clone()));
        assert!(thread_link(&format!("{thread}?prompt=x")).is_none());
        assert_eq!(notification_link(&id), Some(link.clone()));
        assert_eq!(notification_link(&id.replace("async-question-", "turn-")), Some(link));
        for invalid in [id.replace("local", "remote"), id.replace(thread, "bad?prompt=x"), id.replace("async-question-", "orbit-message-"), format!("{id} extra")] {
            assert_eq!(notification_link(&invalid), None);
        }
        let sent = r#"2026-01-01T00:00:00.100Z info [desktop-notifications] show notification actionCount=0 kind=question notificationId=abc"#;
        let at = millis(&json!("2026-01-01T00:00:00.100Z")).unwrap();
        assert_eq!(notification_id(sent, at + 36), Some("abc"));
        assert_eq!(notification_id(sent, at + 251), None);
        assert_eq!(notification_id(sent, at - 1), None);
    }

    fn event(s: &mut Session, at: i64, payload: Value) {
        let kind = match string(&payload, "type") {
            "function_call" | "function_call_output" | "message" => "response_item",
            "turn_context" => "turn_context",
            _ => "event_msg",
        };
        s.line(&json!({"type":kind, "timestamp":at, "payload":payload}).to_string(), |t| t >= 100);
    }

    #[test]
    fn daily_deltas_keep_the_midnight_baseline_and_skip_repeats() {
        let mut s = Session::default();
        for (at, total, last) in [(99, 900, None), (100, 1000, None), (101, 1100, Some(90)), (102, 1100, Some(90)), (103, 20, None)] {
            event(&mut s, at, json!({"type":"token_count","info":{"total_token_usage":{"total_tokens":total},"last_token_usage":{"total_tokens":last}}}));
        }
        assert_eq!(s.tokens, Some(210));
    }

    #[test]
    fn rank_uses_all_chats_for_total_and_only_five_rows() {
        let logs: Vec<_> = (1..=7).map(|i| Session { id: format!("chat{i}"), tokens: Some(i), ..Default::default() }).collect();
        let sessions = logs.iter().map(|s| (s.id.as_str(), s)).collect();
        let index = titles("{\"id\":\"chat7\",\"thread_name\":\"old\"}\ninvalid\n{\"id\":\"chat7\",\"thread_name\":\"new\"}");
        let snapshot = Activity::default().summary(1000, &sessions, &index);
        assert_eq!(snapshot.tokens, Some(28));
        assert_eq!(snapshot.top[0].title, "new");
        assert_eq!(snapshot.top.iter().map(|r| r.tokens).collect::<Vec<_>>(), [7, 6, 5, 4, 3]);
    }

    #[test]
    fn recent_chats_include_small_sessions_outside_the_top_five() {
        let mut logs = Vec::new();
        for n in 1..=7 {
            let mut s = Session { id: format!("chat{n}"), ..Default::default() };
            let usage = json!({"type":"token_count","info":{"total_token_usage":{"total_tokens":n}}});
            event(&mut s, 110 - n, usage.clone());
            event(&mut s, 120, usage);
            logs.push(s);
        }
        event(&mut logs[5], 115, json!({"type":"task_complete"}));
        let sessions = logs.iter().map(|s| (s.id.as_str(), s)).collect();
        let snapshot = Activity::default().summary(120_000, &sessions, &HashMap::new());
        assert_eq!(snapshot.tokens, Some(28));
        assert_eq!(snapshot.top.iter().map(|r| r.tokens).collect::<Vec<_>>(), [7, 6, 5, 4, 3]);
        assert_eq!(snapshot.recent.iter().map(|r| r.tokens).collect::<Vec<_>>(), [6, 1, 2, 3, 4]);
        assert_eq!(snapshot.recent[1].last_active, 109);
    }

    #[test]
    fn asynchronous_questions_wait_for_every_answer() {
        let mut s = Session::default();
        event(&mut s, 100, json!({"type":"task_started"}));
        event(&mut s, 101, json!({"type":"function_call","name":"request_user_input_async","call_id":"c","arguments":r#"{"questions":[{},{}]}"#}));
        event(&mut s, 102, json!({"type":"function_call_output","call_id":"c","output":r#"{"accepted":true}"#}));
        assert_eq!(s.questions.len(), 2);
        for i in 0..2 {
            let reply = json!([{"questionItemId":json!(["request_user_input_async","c",i]).to_string()}]);
            event(&mut s, 103, json!({"type":"message","role":"user","content":[{"text":format!("<send_user_message_question_reply>{reply}</send_user_message_question_reply>")}]}));
            assert_eq!(s.questions.len(), 1 - i);
        }
        event(&mut s, 104, json!({"type":"task_complete"}));
        assert_eq!(s.activity, Some((104000, Phase::Done)));
    }

    fn active(n: usize) -> Session {
        let mut s = Session { id: format!("00000000-0000-0000-0000-{n:012}"), ..Default::default() };
        event(&mut s, 100, json!({"type":"task_started","turn_id":"t"}));
        s
    }

    fn snapshot(logs: &[Session], now: i64) -> Snapshot {
        let mut activity = Activity::default();
        for s in logs {
            activity.session(s);
        }
        activity.summary(now * 1000, &HashMap::new(), &HashMap::new())
    }

    #[test]
    fn pending_counts_threads_across_days_and_keeps_oldest_request() {
        let mut logs: Vec<_> = (0..8).map(active).collect();
        for (i, s) in logs.iter_mut().enumerate().take(7) {
            let request = json!({"type":"exec_approval_request","call_id":"a"});
            event(s, 110 - i as i64, request.clone());
            event(s, 150, request);
        }
        let mut q = json!({"type":"function_call","encrypted_content":"x".repeat(750)});
        q["name"] = json!("request_user_input_async");
        q["call_id"] = json!("q");
        event(&mut logs[0], 102, q.clone());
        event(&mut logs[0], 151, q);
        event(&mut logs[0], 86500, json!({"type":"token_count"}));
        event(&mut logs[7], 86500, json!({"type":"token_count"}));
        let out = snapshot(&logs, 86501);
        assert_eq!((out.waiting(), out.count, out.tasks.len()), (7, 7, 8));
        assert!(out.top.is_empty() && out.recent.is_empty());
        assert_eq!((out.tasks[0].phase, out.tasks[0].since_ms), (Phase::Question, 102000));
        assert_eq!((out.tasks[1].phase, out.tasks[1].since_ms), (Phase::Approval, 104000));
        assert_eq!((out.tasks[7].phase, out.tasks[7].since_ms), (Phase::Working, 100000));
    }

    #[test]
    fn pending_resolves_only_matching_calls_and_ignores_closed_turns() {
        let mut s = active(1);
        let ask = json!({"type":"exec_approval_request","call_id":"a"});
        event(&mut s, 102, ask.clone());
        event(&mut s, 103, json!({"type":"exec_command_begin","call_id":"b"}));
        event(&mut s, 104, json!({"type":"turn_aborted","turn_id":"old"}));
        assert_eq!(snapshot(&[s.clone()], 105).waiting(), 1);
        event(&mut s, 106, json!({"type":"function_call_output","call_id":"a","output":"denied"}));
        event(&mut s, 107, ask.clone());
        assert_eq!(snapshot(&[s.clone()], 108).phase, Some(Phase::Working));
        for (end, phase) in [("turn_cancelled", Phase::Idle), ("task_complete", Phase::Idle), ("turn_failed", Phase::Failed)] {
            let mut s = active(2);
            event(&mut s, 101, ask.clone());
            event(&mut s, 102, json!({"type":end,"turn_id":"t"}));
            event(&mut s, 103, json!({"type":"task_started","turn_id":"t"}));
            event(&mut s, 104, ask.clone());
            let out = snapshot(&[s], 105);
            assert_eq!(out.phase, Some(phase));
            assert!(out.tasks.is_empty());
        }
        let mut activity = Activity::default();
        activity.record(&s.id, "t", 110000, Phase::Idle);
        activity.session(&s);
        assert!(activity.summary(111000, &HashMap::new(), &HashMap::new()).tasks.is_empty());
    }

    #[test]
    fn hooks_respect_automatic_review_completion_and_expiry() {
        let mut s = Session { id: "11111111-1111-1111-1111-111111111111".into(), ..Default::default() };
        event(&mut s, 100, json!({"type":"task_started","turn_id":"t"}));
        let hook = r#"{"11111111-1111-1111-1111-111111111111":{"turnId":"t","state":4,"updatedAt":"1970-01-01T00:01:41.200Z","pendingApprovals":["Bash:1"]}}"#;
        let phase = |s: &Session, now| {
            let mut activity = Activity::default();
            activity.session(s);
            let sessions = HashMap::from([(s.id.as_str(), s)]);
            activity.hooks(hook, &sessions, now);
            activity.summary(now, &sessions, &HashMap::new()).phase.unwrap()
        };
        assert_eq!(phase(&s, 102000), Phase::Approval);
        assert_eq!(phase(&s, 800000), Phase::Idle);
        let mut activity = Activity::default();
        activity.record(&s.id, "t", 100000, Phase::Working);
        activity.session(&s);
        let sessions = HashMap::from([(s.id.as_str(), &s)]);
        activity.hooks(hook, &sessions, 800000);
        assert_eq!(activity.summary(800000, &sessions, &HashMap::new()).waiting(), 1);
        event(&mut s, 102, json!({"type":"turn_context","turn_id":"t","approvals_reviewer":"auto_review"}));
        assert_eq!(phase(&s, 103000), Phase::Working);
        event(&mut s, 103, json!({"type":"task_complete","turn_id":"t"}));
        assert_eq!(phase(&s, 104000), Phase::Idle);
    }
}
