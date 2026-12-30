//! 用同一首歌的常见语速补全只有整句时间的歌词。
use crate::lyrics::{Line, Word};

/// 给每个汉字或英文单词分配四份时间，单词每多一个字母再加一份。
fn units(text: &str) -> Vec<(usize, f64)> {
    let mut units: Vec<(usize, f64)> = Vec::new();
    let mut latin = false;
    for (i, c) in text.char_indices() {
        if c.is_ascii_alphabetic() && latin {
            units.last_mut().unwrap().1 += 1.;
        } else if c.is_alphanumeric() {
            units.push((i, 4.));
        }
        latin = c.is_ascii_alphabetic() || (latin && matches!(c, '\'' | '’'));
    }
    units
}

fn weight(units: &[(usize, f64)]) -> f64 {
    units.iter().map(|(_, w)| w).sum()
}

/// 取每单位时长的中位数，避免间奏和拖长的尾音拉慢整首歌。
fn pace(lines: &[Line]) -> Option<f64> {
    let mut samples = Vec::new();
    for pair in lines.windows(2) {
        let span = pair[1].at - pair[0].at;
        let parts = units(&pair[0].text);
        if parts.len() >= 3 && span > 0. {
            samples.push(span / weight(&parts));
        }
    }
    if samples.len() < 5 {
        return None;
    }
    let middle = samples.len() / 2;
    Some(*samples.select_nth_unstable_by(middle, f64::total_cmp).1)
}

fn estimate(line: &mut Line, until: f64, pace: Option<f64>) {
    let mut parts = units(&line.text);
    if parts.is_empty() || until <= line.at {
        return;
    }
    let last = parts.len() - 1;
    if last > 0 && line.text[parts[last].0..].starts_with(|c: char| c.is_ascii_alphabetic()) {
        parts[last].1 *= 1.5;
    }
    let step = ((until - line.at) / weight(&parts)).min(pace.unwrap_or(f64::INFINITY));
    let mut at = line.at;
    let mut words = Vec::with_capacity(parts.len());
    for (i, &(byte, length)) in parts.iter().enumerate() {
        let from = if i == 0 { 0 } else { byte };
        let end = parts.get(i + 1).map_or(line.text.len(), |p| p.0);
        // 给尾音留出延长空间，避免把整段尾奏分给最后一个字。
        let stop = if i == last { until.min(at + 2. * length * step) } else { at + length * step };
        words.push(Word { at, until: stop, from, end });
        at = stop;
    }
    line.words = words.into_boxed_slice();
}

pub(super) fn prepare(mut lines: Vec<Line>, duration: f64) -> Vec<Line> {
    if lines.iter().any(|l| l.words.is_empty() && !l.text.is_empty()) {
        let pace = pace(&lines);
        for i in 0..lines.len() {
            if lines[i].words.is_empty() && !lines[i].text.is_empty() {
                let until = lines.get(i + 1).map_or(duration, |l| l.at);
                estimate(&mut lines[i], until, pace);
            }
        }
    }
    // 保留空行标记的收声时间，短暂停顿时让高亮停在句尾。
    let mut out: Vec<Line> = Vec::with_capacity(lines.len());
    let mut rows = lines.into_iter().peekable();
    while let Some(line) = rows.next() {
        if line.text.is_empty() {
            while rows.peek().is_some_and(|l| l.text.is_empty()) {
                rows.next();
            }
            if !out.is_empty() && rows.peek().is_some_and(|l| l.at - line.at < 0.8) {
                continue;
            }
        }
        out.push(line);
    }
    out
}
