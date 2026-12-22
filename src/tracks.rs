//! Mémoire du volume de chaque morceau : à la prochaine écoute, l'auto volume part
//! directement au bon niveau au lieu de le chercher pendant 10 à 20 secondes.
//!
//! Tout reste sur l'ordinateur (`track_levels.txt`), et le fichier ne contient que
//! des empreintes : on ne peut pas y lire les titres écoutés.

use std::path::PathBuf;

/// Morceaux gardés, les plus anciens sortent d'abord (environ 100 Ko).
const MAX_TRACKS: usize = 4_000;
/// En dessous, la mesure ne représente pas le morceau.
const MIN_SECONDS: f32 = 45.0;

/// Empreinte d'un morceau (FNV-1a) : la même d'un lancement et d'une version à l'autre.
pub fn track_key(title: &str, artist: &str) -> u64 {
    let bytes = title.bytes().chain([1]).chain(artist.bytes());
    bytes.fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ b as u64).wrapping_mul(0x0100_0000_01b3))
}

#[derive(Default)]
pub struct TrackLevels {
    /// (empreinte, volume moyen en LUFS), du plus ancien au plus récent.
    levels: Vec<(u64, f32)>,
}

fn path() -> Option<PathBuf> {
    crate::config::dir().map(|d| d.join("track_levels.txt"))
}

impl TrackLevels {
    pub fn load() -> Self {
        Self::parse(&path().and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_default())
    }

    fn parse(text: &str) -> Self {
        let levels = text
            .lines()
            .filter_map(|l| l.split_once(' '))
            .filter_map(|(k, v)| Some((u64::from_str_radix(k, 16).ok()?, v.trim().parse::<f32>().ok()?)))
            .filter(|(_, v)| (-60.0..=6.0).contains(v))
            .collect();
        Self { levels }
    }

    fn serialize(&self) -> String {
        self.levels.iter().map(|(k, v)| format!("{k:016x} {v:.1}\n")).collect()
    }

    pub fn get(&self, key: u64) -> Option<f32> {
        self.levels.iter().find(|(k, _)| *k == key).map(|(_, v)| *v)
    }

    /// Retient la mesure si elle est assez longue. Renvoie true si elle est gardée.
    fn insert(&mut self, key: u64, lufs: f32, seconds: f32) -> bool {
        if seconds < MIN_SECONDS || !(-50.0..=6.0).contains(&lufs) {
            return false;
        }
        self.levels.retain(|(k, _)| *k != key);
        self.levels.push((key, lufs));
        let extra = self.levels.len().saturating_sub(MAX_TRACKS);
        self.levels.drain(..extra);
        true
    }

    /// Comme `insert`, et l'écrit sur le disque.
    pub fn remember(&mut self, key: u64, lufs: f32, seconds: f32) {
        if self.insert(key, lufs, seconds)
            && let Some(p) = path()
            && let Err(e) = crate::config::write_atomic(&p, &self.serialize())
        {
            crate::crashlog::log(&format!("track levels not saved: {e}"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_long_enough_measures_and_survives_a_restart() {
        let mut t = TrackLevels::default();
        let (a, b) = (track_key("Un", "X"), track_key("Deux", "X"));
        assert!(!t.insert(a, -12.0, 20.0));
        assert!(t.insert(a, -12.0, 60.0) && t.insert(b, -9.5, 200.0) && t.insert(a, -13.0, 90.0));
        let t = TrackLevels::parse(&t.serialize());
        assert_eq!((t.get(a), t.get(b), t.get(1)), (Some(-13.0), Some(-9.5), None));
    }

    #[test]
    fn drops_the_oldest_and_ignores_broken_lines() {
        let mut t = TrackLevels::parse("n'importe quoi\nff abc\n00000000000000aa NaN\n");
        assert!(t.levels.is_empty());
        for i in 0..MAX_TRACKS as u64 + 5 {
            t.insert(i, -10.0, 60.0);
        }
        assert!(t.levels.len() == MAX_TRACKS && t.get(4).is_none() && t.get(5).is_some());
    }

    #[test]
    fn title_and_artist_dont_mix() {
        assert_ne!(track_key("AB", "C"), track_key("A", "BC"));
    }
}
