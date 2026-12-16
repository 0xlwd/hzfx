//! Visualiseur plein écran : pochette au centre, spectre circulaire autour, halo
//! teinté par la pochette qui respire avec les graves, ligne de paroles en cours.

use super::*;
use crate::lyrics::Lyrics;
use crate::media::LyricsState;

impl RadioApp<'_> {
    pub(super) fn draw_visualizer(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let full = ui.max_rect();
        let p = ui.painter();
        p.rect_filled(full, CornerRadius::ZERO, Color32::from_rgb(0x06, 0x07, 0x08));

        // Clic ou Échap : retour.
        let exit = ui.interact(full, Id::NULL.with("visualizer"), Sense::click());
        if exit.double_clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.core.visualizer = false;
        }

        let center = full.center() - Vec2::new(0.0, full.height() * 0.06);
        let base = (full.height().min(full.width()) * 0.2).max(90.0);
        let pulse = self.bass_energy;

        // Halo d'ambiance.
        glow(p, center, base * (3.2 + 0.6 * pulse), self.halo, 0.8 + 1.8 * pulse);
        glow(p, center, base * 1.8, accent(), 0.4 + pulse);

        // Spectre circulaire, en miroir gauche / droite.
        let n = SPECTRUM_BANDS;
        let inner = base * (1.08 + 0.04 * pulse);
        let max_len = base * 0.9;
        let bar_w = (2.0 * PI * inner / (n as f32 * 2.0) * 0.55).max(2.0);
        for side in [-1.0f32, 1.0] {
            for i in 0..n {
                let level = self.spectrum[i];
                // Graves en bas, aigus en haut.
                let a = PI - (i as f32 + 0.5) / n as f32 * PI;
                let angle = a * side;
                let dir = Vec2::new(angle.sin(), -angle.cos());
                let len = 4.0 + max_len * level;
                let color = mix(self.halo, accent(), 0.35).gamma_multiply(0.45 + 0.55 * level.min(1.0));
                p.line_segment([center + dir * inner, center + dir * (inner + len)], Stroke::new(bar_w, color));
                if self.peak_hold[i] > 0.05 {
                    let hold = inner + 4.0 + max_len * self.peak_hold[i] + 4.0;
                    p.circle_filled(center + dir * hold, bar_w * 0.45, TEXT.gamma_multiply(0.7));
                }
            }
        }

        // Pochette (ou disque de repli).
        let art_rect = Rect::from_center_size(center, Vec2::splat(base * 1.38));
        p.circle_filled(center, base * 1.02, Color32::from_black_alpha(160));
        self.draw_art(ui, art_rect);

        // Titre, artiste, paroles.
        let p = ui.painter();
        let mut y = center.y + base * 1.95 + 10.0;
        let now = self.now_playing();
        if let Some((title, artist, _)) = &now {
            text(p, Pos2::new(center.x, y), Align2::CENTER_TOP, title, 30.0, TEXT);
            y += 40.0;
            text(p, Pos2::new(center.x, y), Align2::CENTER_TOP, artist, 18.0, MUTED);
            y += 44.0;
        }
        let line = self.core.media.with(|np| np.map(|n| (n.version, n.position_now()))).and_then(|(v, pos)| {
            match self.core.media.lyrics_for(v) {
                LyricsState::Found(l) => match &*l {
                    Lyrics::Synced(lines) => Lyrics::current_line(lines, pos).map(|i| lines[i].text.clone()),
                    Lyrics::Plain(_) => None,
                },
                _ => None,
            }
        });
        if let Some(line) = line.filter(|l| !l.is_empty()) {
            let galley = p.layout(line, FontId::proportional(24.0), Color32::PLACEHOLDER, full.width() * 0.7);
            let x = center.x - galley.size().x / 2.0;
            p.galley(Pos2::new(x, y), galley, mix(TEXT, self.halo, 0.4));
        }

        // Indication de sortie, qui s'efface après quelques secondes.
        let hint = 1.0 - ((self.time - self.visualizer_since - 3.0) / 1.0).clamp(0.0, 1.0);
        if hint > 0.0 {
            text(
                p,
                Pos2::new(full.center().x, full.bottom() - 30.0),
                Align2::CENTER_CENTER,
                "Échap ou double-clic pour quitter",
                13.0,
                MUTED.gamma_multiply(hint),
            );
        }
        ctx.request_repaint();
    }
}
