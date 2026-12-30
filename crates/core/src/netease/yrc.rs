//! 读取网易云逐字时间，保留间奏。
use crate::lyrics::{Line, Word};

fn milliseconds(s: &str) -> Option<f64> {
    Some(s.parse::<u32>().ok()? as f64 / 1000.0)
}

/// 读取绝对起点和时长，忽略行尾用于填充间奏的空白。
fn row(s: &str) -> Option<Line> {
    let (header, mut rest) = s.strip_prefix('[')?.split_once(']')?;
    let (start, length) = header.split_once(',')?;
    let start = milliseconds(start)?;
    let until = start + milliseconds(length)?;
    let mut text = String::new();
    let mut words: Vec<Word> = Vec::new();
    let mut previous = start;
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
        if chunk.chars().any(char::is_alphanumeric) {
            let mut from = 0;
            if let Some(prev) = words.last_mut() {
                // 合并同一拍的字，避免只点亮最后一个字。
                if prev.at == at {
                    prev.until = prev.until.max(stop);
                    continue;
                }
                if prev.until == prev.at {
                    prev.until = at;
                }
                // 让标点和空格随前一个字扫过，保留下一字的起点。
                from = text.len() - chunk.trim_start().len();
                prev.end = from;
            }
            words.push(Word { at, until: stop, from, end: 0 });
        }
    }
    let mut line = Line::new(words.first().map_or(start, |w| w.at), &text);
    if let Some(last) = words.last_mut() {
        last.end = line.text.len();
        line.words = words.into_boxed_slice();
    }
    Some(line)
}

fn same_words(a: &str, b: &str) -> bool {
    let letters = |c: &char| c.is_alphanumeric();
    a.chars().filter(letters).flat_map(char::to_lowercase).eq(b.chars().filter(letters).flat_map(char::to_lowercase))
}

/// 按时间就近匹配同一句，保留缺少逐字时间的行。
fn merge(rows: Vec<Line>, lrc: &[Line]) -> Vec<Line> {
    let mut lines: Vec<_> = lrc.iter().filter(|l| !l.text.is_empty()).cloned().collect();
    let mut cursor = 0;
    for row in rows.into_iter().filter(|r| !r.words.is_empty()) {
        let distance = |l: &Line| (l.at - row.at).abs();
        let start = cursor + lines[cursor..].partition_point(|l| l.at < row.at - 3.);
        let candidates = lines[start..].iter().take_while(|l| l.at <= row.at + 3.).enumerate();
        let best = candidates.filter(|(_, l)| same_words(&l.text, &row.text)).min_by(|(_, a), (_, b)| distance(a).total_cmp(&distance(b)));
        let Some((i, _)) = best else { continue };
        let i = start + i;
        if (i == 0 || lines[i - 1].at < row.at) && lines.get(i + 1).is_none_or(|l| row.at < l.at) {
            lines[i] = row;
            cursor = i + 1;
        }
    }
    lines
}

pub(super) fn parse(source: &str, lrc: &[Line], duration: f64) -> Option<Vec<Line>> {
    let limit = duration + 3.;
    let mut rows: Vec<_> = source.lines().map(str::trim).filter_map(row).filter(|l| l.at <= limit && l.words.iter().all(|w| w.until <= limit)).collect();
    let count = rows.iter().filter(|line| !line.words.is_empty()).count();
    if count == 0 {
        return None;
    }
    rows.sort_by(|a, b| a.at.total_cmp(&b.at));
    if count < lrc.iter().filter(|line| !line.text.is_empty()).count() {
        rows = merge(rows, lrc);
    }
    let mut lines = Vec::new();
    if let Some(intro) = lrc.first().filter(|l| l.text.is_empty() && l.at < rows[0].at && !rows[0].text.is_empty()) {
        lines.push(intro.clone());
    }
    let mut rows = rows.into_iter().peekable();
    while let Some(line) = rows.next() {
        let next = rows.peek().map_or(duration, |l| l.at);
        let last = line.words.last().map_or(line.at, |w| w.at);
        let end = line.words.last().map_or(line.at, |w| w.until);
        let pause = lrc.get(lrc.partition_point(|l| l.at <= last)).filter(|l| l.text.is_empty() && l.at < next);
        // 等尾音唱完再显示空行，缺少空行时只标出两秒以上的停顿。
        let gap = pause.map(|l| l.at.max(end)).or_else(|| (next - end >= 2.0 && end > last).then_some(end));
        let show_gap = !line.text.is_empty() && rows.peek().is_none_or(|l| !l.text.is_empty());
        lines.push(line);
        if let Some(at) = gap.filter(|at| show_gap && *at < next) {
            lines.push(Line::new(at, ""));
        }
    }
    Some(lines)
}
