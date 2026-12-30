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

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub phase: Option<Phase>,
    pub count: usize,
    pub tokens: Option<u64>,
    pub top: Vec<Chat>,
    pub recent: Vec<Chat>,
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
    questions: HashSet<(String, usize)>,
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
        self.activity.is_some_and(|(at, phase)| now - at <= STALE_MS && matches!(phase, Phase::Working | Phase::Approval))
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
            && !(head.contains("response_item") && (!self.questions.is_empty() || head.contains("request_user_input") || head.contains("AskUserQuestion")))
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
        let Some(at) = millis(&v["timestamp"]) else { return };
        let event = string(p, "type");
        if kind == "turn_context" {
            self.turn = string(p, "turn_id").into();
            self.automatic = string(p, "approvals_reviewer") == "auto_review";
            return;
        }
        if kind == "response_item" {
            if self.activity.is_some_and(|(_, phase)| phase == Phase::Working) && self.input(p, event) {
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
                self.turn = string(p, "turn_id").into();
                self.automatic = false;
                self.questions.clear();
                self.activity = Some((at, Phase::Working));
            }
            "exec_approval_request" | "apply_patch_approval_request" if !self.automatic => self.activity = Some((at, Phase::Approval)),
            "exec_command_begin" | "patch_apply_begin" if self.activity.is_some_and(|(_, phase)| phase == Phase::Approval) => self.activity = Some((at, Phase::Working)),
            "task_complete" | "task_completed" | "turn_complete" | "turn_completed" | "turn_aborted" | "turn_cancelled" | "turn_canceled" | "turn_stopped" | "task_failed" | "turn_failed"
            | "task_error" | "turn_error" => {
                let turn = string(p, "turn_id");
                if !turn.is_empty() && !self.turn.is_empty() && turn != self.turn {
                    return;
                }
                self.questions.clear();
                let failed = event.ends_with("failed") || event.ends_with("error");
                self.activity = Some((at, if failed { Phase::Failed } else { Phase::Idle }));
            }
            _ => {}
        }
    }

    fn input(&mut self, p: &Value, event: &str) -> bool {
        let id = string(p, "call_id");
        match event {
            "function_call" | "custom_tool_call" if !id.is_empty() => {
                let name = string(p, "name");
                if !name.ends_with("request_user_input") && !name.ends_with("request_user_input_async") && name != "AskUserQuestion" {
                    return false;
                }
                let args = p.get("arguments").or_else(|| p.get("input")).and_then(Value::as_str).and_then(|s| serde_json::from_str::<Value>(s).ok());
                let n = args.as_ref().and_then(|a| a["questions"].as_array()).map_or(1, Vec::len).clamp(1, 128);
                self.questions.extend((0..n).map(|i| (id.into(), i)));
                true
            }
            "function_call_output" | "custom_tool_call_output" if self.questions.iter().any(|q| q.0 == id) => {
                // 保留异步提问，直到收到用户的逐项回复。
                if !serde_json::from_str::<Value>(string(p, "output")).is_ok_and(|o| o["accepted"] == true) {
                    self.questions.retain(|q| q.0 != id);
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

#[derive(Default)]
pub struct Activity {
    latest: HashMap<String, (i64, Phase)>,
}

impl Activity {
    pub fn record(&mut self, id: &str, at: i64, phase: Phase) {
        if self.latest.get(id).is_none_or(|(prev, _)| at >= *prev) {
            self.latest.insert(id.to_owned(), (at, phase));
        }
    }

    pub fn session(&mut self, s: &Session) {
        if let Some((at, phase)) = s.activity {
            self.record(&s.id, at, if s.questions.is_empty() { phase } else { Phase::Question });
        }
    }

    pub fn hooks(&mut self, json: &str, sessions: &HashMap<&str, &Session>, now: i64) {
        let Ok(Value::Object(hooks)) = serde_json::from_str(json) else { return };
        for (id, hook) in hooks {
            let Some(at) = millis(&hook["updatedAt"]) else { continue };
            if now - at > STALE_MS {
                continue;
            }
            let phase = match hook["state"].as_u64() {
                Some(2) => Phase::Idle,
                Some(3) => Phase::Working,
                Some(4) => Phase::Approval,
                Some(5) => Phase::Question,
                _ => continue,
            };
            let turn = string(&hook, "turnId");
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
            if let Some(&(last, local)) = self.latest.get(&id) {
                if last > at && (phase != Phase::Approval || matches!(local, Phase::Idle | Phase::Failed)) || local == Phase::Question && phase == Phase::Working {
                    continue;
                }
            }
            self.latest.insert(id, (at, phase));
        }
    }

    pub fn summary(&self, now: i64, sessions: &HashMap<&str, &Session>, titles: &HashMap<String, String>) -> Snapshot {
        let mut out = Snapshot { phase: (!self.latest.is_empty() || !sessions.is_empty()).then_some(Phase::Idle), ..Default::default() };
        for phase in [Phase::Approval, Phase::Question, Phase::Working, Phase::Failed] {
            let count = self.latest.values().filter(|&&(at, p)| p == phase && now - at <= STALE_MS).count();
            if count > 0 {
                out.phase = Some(phase);
                out.count = if phase == Phase::Failed { 0 } else { count };
                break;
            }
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
        let chat = |&(id, tokens, at): &(&str, u64, i64)| {
            let title = titles.get(id).map(|s| s.trim()).filter(|s| !s.is_empty()).map_or_else(
                || format!("…{}", id.chars().skip(id.chars().count().saturating_sub(8)).collect::<String>()),
                |s| s.chars().take(128).collect::<String>().split_whitespace().collect::<Vec<_>>().join(" "),
            );
            Chat { title, tokens, last_active: at / 1000 }
        };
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
        assert_eq!(s.activity, Some((104000, Phase::Idle)));
    }

    #[test]
    fn hooks_respect_automatic_review_completion_and_expiry() {
        let mut s = Session { id: "thread".into(), ..Default::default() };
        event(&mut s, 100, json!({"type":"task_started","turn_id":"t"}));
        let hook = r#"{"thread":{"turnId":"t","state":4,"updatedAt":"1970-01-01T00:01:41.200Z","pendingApprovals":["Bash:1"]}}"#;
        let phase = |s: &Session, now| {
            let mut activity = Activity::default();
            activity.session(s);
            let sessions = HashMap::from([("thread", s)]);
            activity.hooks(hook, &sessions, now);
            activity.summary(now, &sessions, &HashMap::new()).phase.unwrap()
        };
        assert_eq!(phase(&s, 102000), Phase::Approval);
        assert_eq!(phase(&s, 800000), Phase::Idle);
        event(&mut s, 102, json!({"type":"turn_context","turn_id":"t","approvals_reviewer":"auto_review"}));
        assert_eq!(phase(&s, 103000), Phase::Working);
        event(&mut s, 103, json!({"type":"task_complete","turn_id":"t"}));
        assert_eq!(phase(&s, 104000), Phase::Idle);
    }
}
