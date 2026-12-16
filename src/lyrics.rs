//! Paroles via LRCLIB (base de paroles libre et publique, https://lrclib.net).
//! Les paroles « synchronisées » ont un horodatage par ligne (format LRC).

use std::process::Command;

#[derive(Debug, PartialEq)]
pub enum Lyrics {
    /// (début de la ligne en secondes, texte), trié.
    Synced(Vec<(f32, String)>),
    Plain(Vec<String>),
}

impl Lyrics {
    /// Index de la ligne en cours à `t` secondes (paroles synchronisées).
    pub fn current_line(lines: &[(f32, String)], t: f32) -> Option<usize> {
        match lines.partition_point(|(start, _)| *start <= t) {
            0 => None,
            n => Some(n - 1),
        }
    }
}

/// Lignes « [mm:ss.xx] texte » → (secondes, texte). Une ligne peut porter plusieurs horodatages.
pub fn parse_lrc(text: &str) -> Vec<(f32, String)> {
    let mut out = Vec::new();
    for line in text.lines() {
        let mut rest = line.trim();
        let mut times = Vec::new();
        while let Some(stripped) = rest.strip_prefix('[') {
            let Some(end) = stripped.find(']') else { break };
            let tag = &stripped[..end];
            rest = &stripped[end + 1..];
            if let Some((m, s)) = tag.split_once(':') {
                if let (Ok(m), Ok(s)) = (m.parse::<f32>(), s.parse::<f32>()) {
                    times.push(m * 60.0 + s);
                }
            }
        }
        for t in times {
            out.push((t, rest.trim().to_string()));
        }
    }
    out.sort_by(|a, b| a.0.total_cmp(&b.0));
    out
}

fn curl(args: &[&str]) -> Option<Vec<u8>> {
    let mut cmd = Command::new(if cfg!(windows) { "curl.exe" } else { "curl" });
    cmd.args(["-sS", "--fail", "--max-time", "10", "-H", "User-Agent: Radio FX v0.1 (https://github.com/0xlwd/radio-fx)"])
        .args(args);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // pas de console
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

/// « Titre - Remastered 2011 » ou « Titre (feat. X) » → « Titre ».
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
        assert_eq!(lines, vec![(5.0, "Refrain".into()), (12.5, "Ligne A".into()), (62.0, "Refrain".into())]);
        assert_eq!(Lyrics::current_line(&lines, 3.0), None);
        assert_eq!(Lyrics::current_line(&lines, 13.0), Some(1));
        assert_eq!(Lyrics::current_line(&lines, 100.0), Some(2));
    }

    #[test]
    fn simplifies_titles() {
        assert_eq!(simplify_title("Song - Remastered 2011"), "Song");
        assert_eq!(simplify_title("Song (feat. X)"), "Song");
        assert_eq!(simplify_title("Song"), "Song");
    }
}
