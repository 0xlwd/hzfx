//! Lyrics from LRCLIB (free and public lyrics database, https://lrclib.net).
//! "Synced" lyrics have a timestamp per line (LRC format).

use std::process::Command;

#[derive(Debug, PartialEq, Clone)]
pub struct LyricLine {
    /// Start of the line, in seconds.
    pub start: f32,
    pub text: String,
    /// Word by word timestamps, when the file has them ("<mm:ss.xx>word"):
    /// (start of the word in seconds, position of the word in characters in `text`).
    pub words: Vec<(f32, usize)>,
}

#[derive(Debug, PartialEq)]
pub enum Lyrics {
    Synced(Vec<LyricLine>),
    Plain(Vec<String>),
}

impl Lyrics {
    /// Index of the current line at `t` seconds (synced lyrics).
    pub fn current_line(lines: &[LyricLine], t: f32) -> Option<usize> {
        match lines.partition_point(|l| l.start <= t) {
            0 => None,
            n => Some(n - 1),
        }
    }

    /// Karaoke progress in line `i` at `t` seconds, in characters.
    /// With timed words, it follows the words; otherwise the text is spread over the
    /// length of the line (until the next one, 8 s at most).
    pub fn karaoke_chars(lines: &[LyricLine], i: usize, t: f32) -> f32 {
        let line = &lines[i];
        let len = line.text.chars().count() as f32;
        let end = lines.get(i + 1).map_or(line.start + 5.0, |n| n.start).min(line.start + 8.0);
        if line.words.is_empty() {
            let frac = ((t - line.start) / (end - line.start).max(0.1)).clamp(0.0, 1.0);
            return frac * len;
        }
        // Current word, then interpolation up to the start of the next one.
        let k = line.words.partition_point(|(w, _)| *w <= t);
        if k == 0 {
            return 0.0;
        }
        let (w_start, c_start) = line.words[k - 1];
        let (w_end, c_end) = line.words.get(k).copied().unwrap_or((end, len as usize));
        let frac = ((t - w_start) / (w_end - w_start).max(0.05)).clamp(0.0, 1.0);
        c_start as f32 + frac * (c_end as f32 - c_start as f32)
    }
}

/// "mm:ss.xx" → seconds.
fn parse_time(tag: &str) -> Option<f32> {
    let (m, s) = tag.split_once(':')?;
    Some(m.trim().parse::<f32>().ok()? * 60.0 + s.trim().parse::<f32>().ok()?)
}

/// Removes the "<mm:ss.xx>" marks of a line and notes where each word starts.
fn parse_words(raw: &str) -> (String, Vec<(f32, usize)>) {
    let mut text = String::new();
    let mut words = Vec::new();
    let mut rest = raw;
    while let Some(open) = rest.find('<') {
        let Some(close) = rest[open..].find('>') else { break };
        text.push_str(&rest[..open]);
        let tag = &rest[open + 1..open + close];
        match parse_time(tag) {
            Some(t) => words.push((t, text.chars().count())),
            None => text.push_str(&rest[open..=open + close]),
        }
        rest = &rest[open + close + 1..];
    }
    text.push_str(rest);
    // Leading spaces are removed: shift the positions accordingly.
    let lead = text.chars().take_while(|c| c.is_whitespace()).count();
    let trimmed = text.trim().to_string();
    let words = words.into_iter().map(|(t, c)| (t, c.saturating_sub(lead))).collect();
    (trimmed, words)
}

/// "[mm:ss.xx] text" lines (words may be timed too). A line can carry several
/// timestamps.
pub fn parse_lrc(text: &str) -> Vec<LyricLine> {
    let mut out = Vec::new();
    for line in text.lines() {
        let mut rest = line.trim();
        let mut times = Vec::new();
        while let Some(stripped) = rest.strip_prefix('[') {
            let Some(end) = stripped.find(']') else { break };
            if let Some(t) = parse_time(&stripped[..end]) {
                times.push(t);
            }
            rest = &stripped[end + 1..];
        }
        let (text, words) = parse_words(rest);
        for t in times {
            out.push(LyricLine { start: t, text: text.clone(), words: words.clone() });
        }
    }
    out.sort_by(|a, b| a.start.total_cmp(&b.start));
    out
}

fn curl(args: &[&str]) -> Option<Vec<u8>> {
    let mut cmd = Command::new(if cfg!(windows) { "curl.exe" } else { "curl" });
    cmd.args(["-sS", "--fail", "--max-time", "10", "-H", "User-Agent: Radio FX v0.1 (https://github.com/0xlwd/radio-fx)"])
        .args(args);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // no console
    }
    let out = cmd.output().ok()?;
    out.status.success().then_some(out.stdout)
}

fn search(track: &str, artist: &str) -> Vec<serde_json::Value> {
    let t = format!("track_name={track}");
    let a = format!("artist_name={artist}");
    let Some(body) = curl(&["--get", "--data-urlencode", &t, "--data-urlencode", &a, "https://lrclib.net/api/search"]) else {
        return Vec::new();
    };
    serde_json::from_slice::<Vec<serde_json::Value>>(&body).unwrap_or_default()
}

/// "Title - Remastered 2011" or "Title (feat. X)" → "Title".
fn simplify_title(title: &str) -> String {
    let cut = title.find(" - ").into_iter().chain(title.find(" (")).chain(title.find(" [")).min();
    cut.map_or(title, |i| &title[..i]).trim().to_string()
}

pub fn fetch(title: &str, artist: &str, duration_s: Option<f32>) -> Option<Lyrics> {
    let mut results = search(title, artist);
    if results.is_empty() {
        let simple = simplify_title(title);
        if simple != title {
            results = search(&simple, artist);
        }
    }
    let close_duration = |r: &serde_json::Value| match (duration_s, r["duration"].as_f64()) {
        (Some(d), Some(rd)) => (rd as f32 - d).abs() < 4.0,
        _ => true,
    };
    let synced = |r: &&serde_json::Value| r["syncedLyrics"].as_str().is_some_and(|s| !s.is_empty());
    let best = results
        .iter()
        .find(|r| synced(r) && close_duration(r))
        .or_else(|| results.iter().find(synced))
        .or_else(|| results.iter().find(|r| r["plainLyrics"].as_str().is_some_and(|s| !s.is_empty())))?;
    if let Some(lrc) = best["syncedLyrics"].as_str().filter(|s| !s.is_empty()) {
        let lines = parse_lrc(lrc);
        if !lines.is_empty() {
            return Some(Lyrics::Synced(lines));
        }
    }
    let plain = best["plainLyrics"].as_str()?;
    Some(Lyrics::Plain(plain.lines().map(str::to_string).collect()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_lrc_with_multiple_tags() {
        let lines = parse_lrc("[00:12.50]Ligne A\n[01:02.00][00:05.00]Refrain\nsans horodatage\n[ar:Artiste]");
        let simple: Vec<(f32, &str)> = lines.iter().map(|l| (l.start, l.text.as_str())).collect();
        assert_eq!(simple, vec![(5.0, "Refrain"), (12.5, "Ligne A"), (62.0, "Refrain")]);
        assert_eq!(Lyrics::current_line(&lines, 3.0), None);
        assert_eq!(Lyrics::current_line(&lines, 13.0), Some(1));
        assert_eq!(Lyrics::current_line(&lines, 100.0), Some(2));
    }

    #[test]
    fn parses_word_timestamps_and_follows_them() {
        let lines = parse_lrc("[00:10.00]<00:10.00>Un <00:11.00>deux <00:12.00>trois\n[00:14.00]suite");
        assert_eq!(lines[0].text, "Un deux trois");
        assert_eq!(lines[0].words, vec![(10.0, 0), (11.0, 3), (12.0, 8)]);
        // At exactly 11 s, the karaoke is at the start of "deux".
        assert!((Lyrics::karaoke_chars(&lines, 0, 11.0) - 3.0).abs() < 0.01);
        // Without timed words: spread over the length (14 → 19 s for the last line).
        assert!((Lyrics::karaoke_chars(&lines, 1, 16.5) - 2.5).abs() < 0.01);
    }

    #[test]
    fn simplifies_titles() {
        assert_eq!(simplify_title("Song - Remastered 2011"), "Song");
        assert_eq!(simplify_title("Song (feat. X)"), "Song");
        assert_eq!(simplify_title("Song"), "Song");
    }
}
