//! 读取网易云逐字时间，保留间奏。
use crate::lyrics::{Line, Word};

fn milliseconds(s: &str) -> Option<f64> {
    Some(s.parse::<u32>().ok()? as f64 / 1000.0)
}

/// 读取绝对起点和时长，忽略行尾用于填充间奏的空白。
fn row(s: &str) -> Option<(Line, f64)> {
    let (header, mut rest) = s.strip_prefix('[')?.split_once(']')?;
    let (start, length) = header.split_once(',')?;
    let start = milliseconds(start)?;
    let until = start + milliseconds(length)?;
    let mut text = String::new();
    let mut words = Vec::new();
    let (mut previous, mut end) = (start, start);
    while !rest.is_empty() {
        let (tag, tail) = rest.strip_prefix('(')?.split_once(')')?;
        let mut fields = tag.split(',');
        let at = milliseconds(fields.next()?)?;
        let stop = at + milliseconds(fields.next()?)?;
        fields.next()?.parse::<u32>().ok()?;
        if at < previous || stop > until + 0.001 {
            return None;
        }
        previous = at;
        let next = tail.match_indices('(').find(|(i, _)| tail[i + 1..].trim_start_matches(|c: char| c.is_ascii_digit()).starts_with(','));
        let (chunk, after) = tail.split_at(next.map_or(tail.len(), |(i, _)| i));
        rest = after;
        text.push_str(if text.is_empty() { chunk.trim_start() } else { chunk });
        if !chunk.trim().is_empty() {
            words.push(Word { at, until: stop, from: text.len() - chunk.trim_start().len(), end: text.trim_end().len() });
            end = stop;
        }
    }
    let mut line = Line::new(words.first().map_or(start, |w| w.at), &text);
    if !line.text.is_empty() {
        line.words = words.into_boxed_slice();
    }
    Some((line, end))
}

pub(super) fn parse(source: &str, lrc: &[Line], duration: f64) -> Option<Vec<Line>> {
    let mut rows = source.lines().map(str::trim).filter(|s| s.starts_with('[')).map(row).collect::<Option<Vec<_>>>()?;
    let count = rows.iter().filter(|(line, _)| !line.text.is_empty()).count();
    if count == 0 || rows.iter().any(|(_, end)| *end > duration + 3.0) {
        return None;
    }
    rows.sort_by(|a, b| a.0.at.total_cmp(&b.0.at));
    if count < lrc.iter().filter(|line| !line.text.is_empty()).count() {
        // 按顺序核对缺行的逐字歌词，保留只有整句时间的行。
        let mut timed = rows.into_iter().filter(|(l, _)| !l.text.is_empty()).peekable();
        rows = Vec::with_capacity(lrc.len());
        for l in lrc {
            if timed.peek().is_some_and(|(t, _)| t.text == l.text && (t.at - l.at).abs() <= 3.0) {
                rows.push(timed.next()?);
            } else {
                rows.push((l.clone(), l.at));
            }
        }
        if timed.next().is_some() || !rows.is_sorted_by(|a, b| a.0.at <= b.0.at) {
            return None;
        }
    }
    let mut lines = Vec::new();
    if let Some(intro) = lrc.first().filter(|l| l.text.is_empty() && l.at < rows[0].0.at && !rows[0].0.text.is_empty()) {
        lines.push(intro.clone());
    }
    let mut rows = rows.into_iter().peekable();
    while let Some((line, end)) = rows.next() {
        let next = rows.peek().map_or(duration, |(l, _)| l.at);
        let last = line.words.last().map_or(line.at, |w| w.at);
        let pause = lrc.get(lrc.partition_point(|l| l.at <= last)).filter(|l| l.text.is_empty() && l.at < next);
        // 优先沿用空行时间，缺少空行时只标出两秒以上的停顿。
        let gap = pause.map(|l| l.at).or_else(|| (next - end >= 2.0 && end > last).then_some(end));
        let show_gap = !line.text.is_empty() && rows.peek().is_none_or(|(l, _)| !l.text.is_empty());
        lines.push(line);
        if let Some(at) = gap.filter(|_| show_gap) {
            lines.push(Line::new(at, ""));
        }
    }
    Some(lines)
}
