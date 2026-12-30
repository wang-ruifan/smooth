//! The words of a song and when each line of them is sung.
use crate::search::encode;
use serde_json::Value;
use std::sync::Arc;
use std::time::Duration;

pub const PAUSE: &str = "...";

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Word {
    pub at: f64,
    pub until: f64,
    pub from: usize,
    pub end: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    /// Seconds from the start.
    pub at: f64,
    /// Empty while nobody sings.
    pub text: String,
    pub(crate) words: Box<[Word]>,
}

impl Line {
    pub fn new(at: f64, text: &str) -> Self {
        let text = text.trim();
        let pause = text.chars().all(|c| c.is_whitespace() || matches!(c, '♩'..='♬' | '🎵' | '🎶' | '\u{fe0f}' | '…' | '.' | '·'));
        Self { at, text: if pause { String::new() } else { text.into() }, words: Box::default() }
    }

    pub fn display(&self) -> &str {
        if self.text.is_empty() {
            PAUSE
        } else {
            &self.text
        }
    }

    /// 按整句时长均分每个字，空格和标点跟随前一个字。
    fn estimate(&self, now: f64, until: f64) -> (Word, Option<f64>) {
        let letters = self.text.char_indices().filter(|(_, c)| c.is_alphanumeric());
        let count = letters.clone().count();
        let mut word = Word { at: self.at, until, from: 0, end: self.text.len() };
        if count > 1 && until > self.at {
            let step = (until - self.at) / count as f64;
            for (i, (byte, _)) in letters.enumerate().skip(1) {
                let at = self.at + step * i as f64;
                if at > now {
                    word.until = at;
                    word.end = byte;
                    return (word, Some(at));
                }
                word.at = at;
                word.from = byte;
            }
        }
        (word, None)
    }
}

#[derive(Default)]
pub struct Progress<'a> {
    pub index: Option<usize>,
    pub text: &'a str,
    /// 标出当前字在整句中的字节范围。
    pub from: usize,
    pub sung: usize,
    pub fraction: f32,
    pub remaining: Duration,
    pub next: Option<f64>,
}

/// 从播放位置直接计算高亮范围和下次刷新时间，支持倒退和跳转。
pub fn progress(lines: &[Line], now: f64, duration: f64) -> Progress<'_> {
    let Some(i) = line_at(lines, now) else {
        return Progress { text: PAUSE, next: lines.first().map(|l| l.at), ..Default::default() };
    };
    let line = &lines[i];
    let next = lines.get(i + 1).map(|l| l.at);
    if line.text.is_empty() {
        return Progress { index: Some(i), text: PAUSE, next, ..Default::default() };
    }
    let (word, following) = if line.words.is_empty() {
        line.estimate(now, next.unwrap_or(duration))
    } else {
        let n = line.words.partition_point(|w| w.at <= now);
        (line.words[n.saturating_sub(1)], line.words.get(n).map(|w| w.at))
    };
    let next = following.filter(|at| next.is_none_or(|end| *at < end)).or(next);
    // 在字尾停住，遇到重叠的时间则在下一字开始前扫完。
    let until = word.until.min(next.unwrap_or(duration));
    let fraction = if until > word.at { ((now - word.at) / (until - word.at)).clamp(0., 1.) as f32 } else { 1. };
    let remaining = Duration::try_from_secs_f64((until - now).max(0.)).unwrap_or_default();
    Progress { index: Some(i), text: line.display(), from: word.from, sung: word.end, fraction, remaining, next }
}

/// One recording of a song.
#[derive(Clone, Debug, PartialEq)]
pub struct Song {
    pub duration: f64,
    pub lines: Arc<[Line]>,
}

/// Seconds in `mm:ss`, `mm:ss.xx` or `mm:ss:xx`.
fn time(s: &str) -> Option<f64> {
    let (m, rest) = s.split_once(':')?;
    let m: u32 = m.trim().parse().ok()?;
    let s: f64 = rest.trim().replacen(':', ".", 1).parse().ok()?;
    (s.is_finite() && (0.0..60.0).contains(&s)).then_some(m as f64 * 60.0 + s)
}
/// Lines like `[01:02.50] words`, with several times in front if they are sung again.
pub fn parse(lrc: &str) -> Vec<Line> {
    let (mut out, mut offset) = (vec![], 0.0);
    for l in lrc.lines() {
        let (mut rest, mut times) = (l.trim(), vec![]);
        while let Some((tag, after)) = rest.strip_prefix('[').and_then(|r| r.split_once(']')) {
            if let Some(t) = time(tag) {
                times.push(t);
            } else if let Some(ms) = tag.strip_prefix("offset:").and_then(|o| o.trim().parse::<i32>().ok()) {
                offset = ms as f64 / 1000.0;
            } else {
                break;
            }
            rest = after.trim_start();
        }
        out.extend(times.into_iter().map(|at| Line::new(at, rest)));
    }
    // A positive offset means the words come sooner.
    out.iter_mut().for_each(|l| l.at = (l.at - offset).max(0.0));
    out.sort_by(|a, b| a.at.total_cmp(&b.at));
    out
}

/// The title without what shops and video sites add to it.
fn plain(title: &str) -> String {
    const WORDS: [&str; 8] = ["feat", "featuring", "ft", "audio", "áudio", "explicit", "4k", "hd"];
    const BEGINNINGS: [&str; 7] = ["official", "video", "vídeo", "clipe", "lyric", "remaster", "visuali"];
    let extra = |s: &str| s.to_lowercase().split(|c: char| !c.is_alphanumeric()).any(|w| WORDS.contains(&w) || BEGINNINGS.iter().any(|b| w.starts_with(b)));
    let mut t = title.trim().to_string();
    while let Some(open) = t.char_indices().filter(|c| matches!(c.1, '(' | '[')).map(|c| c.0).find(|i| extra(t[*i..].split([')', ']']).next().unwrap_or(""))) {
        let end = t[open..].find([')', ']']).map_or(t.len(), |e| open + e + 1);
        t.replace_range(open..end, "");
    }
    if let Some((song, more)) = t.rsplit_once(" - ") {
        if extra(more) {
            t = song.to_string();
        }
    }
    let t = t.split_whitespace().collect::<Vec<_>>().join(" ");
    if t.is_empty() {
        title.trim().to_string()
    } else {
        t
    }
}
/// Where to ask for a song; `None` for what is hardly one.
pub fn address(title: &str, artist: &str, duration: f64) -> Option<String> {
    let artist = artist.trim().trim_end_matches(" - Topic").trim_end_matches("VEVO").trim();
    if title.trim().is_empty() || artist.is_empty() || duration > 0.0 && !(40.0..1200.0).contains(&duration) {
        return None;
    }
    // Video sites put the artist in front, and some channels leave out the spaces of the name. This goes before
    // anything else is cut away: "Video Games" behind it is the song.
    let name = |s: &str| s.split_whitespace().collect::<String>().to_lowercase();
    let (artist, title) = title.split_once(" - ").filter(|(a, _)| name(a) == name(artist)).unwrap_or((artist, title));
    Some(format!("https://lrclib.net/api/search?track_name={}&artist_name={}", encode(&plain(title)), encode(artist.trim())))
}
/// The recordings in an answer that say when each line is sung.
pub fn songs(json: &str) -> Vec<Song> {
    let v: Value = serde_json::from_str(json).unwrap_or_default();
    let song = |x: &Value| {
        let lines = parse(x["syncedLyrics"].as_str()?);
        (lines.len() > 1).then_some(Song { duration: x["duration"].as_f64()?, lines: lines.into() })
    };
    v.as_array().into_iter().flatten().filter_map(song).collect()
}
/// The recording that is as long as what is playing. In another one the words would come at the wrong time.
pub fn pick(songs: &[Song], duration: f64) -> Option<&Song> {
    let off = |s: &Song| (s.duration - duration).abs();
    songs.iter().filter(|s| duration > 0.0 && off(s) <= 3.0).min_by(|a, b| off(a).total_cmp(&off(b)))
}
/// The line at `t`, unless the first one is still to come.
pub fn line_at(lines: &[Line], t: f64) -> Option<usize> {
    lines.partition_point(|l| l.at <= t).checked_sub(1)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reads_lines_in_order() {
        let l = parse("[ar:Somebody]\n[00:12.50] First\n[01:02.00][00:30:25] Again \n[00:20.00]\nno time\n[99] [00:61.0] odd\n[00:01.5");
        let want = [(12.5, "First"), (20.0, ""), (30.25, "Again"), (62.0, "Again")];
        assert_eq!(l, want.map(|(at, text)| Line::new(at, text)));
        assert_eq!(parse("[offset:500]\n[00:02.00]a\n[00:00.10]b").iter().map(|l| l.at).collect::<Vec<_>>(), [0.0, 1.5]);
        assert_eq!([0.0, 12.5, 29.0, 500.0].map(|t| line_at(&l, t)), [None, Some(0), Some(1), Some(3)]);
    }

    #[test]
    fn lyric_pauses_show_dots_before_and_between_lines() {
        let lines = parse("[00:02]甲\n[00:03]\n[00:04]♪ ♫\n[00:05]🎵️ 🎶\n[00:06]♪ 乙");
        for time in [0., 3., 4., 5.] {
            let p = progress(&lines, time, 8.);
            assert_eq!((p.text, p.sung), ("...", 0));
            assert_eq!(p.next, Some((time + 1.0).max(2.0)));
        }
        assert_eq!(progress(&lines, 6., 8.).text, "♪ 乙");
    }

    #[test]
    fn line_timing_estimates_each_character_and_rewinds() {
        let lines = parse("[00:02]甲， 乙丙\n[00:08]♪\n[00:09]a\u{301}𠮷");
        let at = |t| {
            let p = progress(&lines, t, 12.);
            (&p.text[..p.sung], p.next)
        };
        assert_eq!(at(2.), ("甲， ", Some(4.)));
        assert_eq!(at(6.), ("甲， 乙丙", Some(8.)));
        assert_eq!(at(5.9), ("甲， 乙", Some(6.)));
        assert_eq!(at(9.), ("a\u{301}", Some(10.5)));
        assert_eq!(at(10.5), ("a\u{301}𠮷", None));
    }

    #[test]
    fn lyric_sweep_interpolates_between_estimated_character_boundaries() {
        let lines = parse("[00:02]甲乙\n[00:06]♪\n[00:08]丙");
        let at = |t| progress(&lines, t, 10.);
        assert_eq!((at(2.).fraction, at(3.).fraction, at(3.5).fraction), (0., 0.5, 0.75));
        assert_eq!((at(4.).from, at(4.).sung, at(4.).fraction), (3, 6, 0.));
        assert_eq!(at(5.).remaining, Duration::from_secs(1));
        assert_eq!(at(6.).remaining, Duration::ZERO);
        assert_eq!(at(9.).fraction, 0.5);
    }
    #[test]
    fn asks_for_the_song_itself() {
        for (title, want) in [
            ("Song (feat. Other) [Official Video]", "Song"),
            ("Song - 2011 Remaster", "Song"),
            ("Song (Part 2)", "Song (Part 2)"),
            ("Song - Live", "Song - Live"),
            ("Canção (Clipe Oficial", "Canção"),
            ("(Official Video)", "(Official Video)"),
            ("Song (Defeated)", "Song (Defeated)"),
            ("Song (Remastered 2009) [HD]", "Song"),
        ] {
            assert_eq!(plain(title), want);
        }
        assert_eq!(address("Band - A Song (Official Audio)", "Band - Topic", 200.0).unwrap(), "https://lrclib.net/api/search?track_name=A%20Song&artist_name=Band");
        // The words that are cut away can also be a part of the song.
        assert_eq!(address("A Band - Video Games (Official Video)", "A Band", 200.0).unwrap(), "https://lrclib.net/api/search?track_name=Video%20Games&artist_name=A%20Band");
        // Such channels are written without spaces.
        assert_eq!(address("A Band - Song", "ABandVEVO", 200.0).unwrap(), "https://lrclib.net/api/search?track_name=Song&artist_name=A%20Band");
        assert_eq!((address("Talk", "", 200.0), address("Talk", "Channel", 5000.0), address(" ", "x", 200.0)), (None, None, None));
    }
    #[test]
    fn takes_the_recording_of_the_same_length() {
        let s = songs(
            r#"[{"duration":200.0,"syncedLyrics":"[00:01.00]a\n[00:02.00]b"},{"duration":203.4,"syncedLyrics":"[00:03.00]c\n[00:04.00]d"},{"duration":201,"syncedLyrics":null},{"duration":201,"syncedLyrics":""}]"#,
        );
        assert_eq!(s.len(), 2);
        assert_eq!([199.0, 202.9, 210.0, 0.0].map(|d| pick(&s, d).map(|s| s.lines[0].text.as_str())), [Some("a"), Some("c"), None, None]);
        assert!(songs("<html>").is_empty());
    }
}
