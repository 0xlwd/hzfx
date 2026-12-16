//! Panneau latéral à onglets : égaliseur, casque, presets, paroles, réglages.

use super::eq_graph::{self, Axes};
use super::*;
use crate::dsp::filters::response_db;
use crate::lyrics::{LyricLine, Lyrics};
use crate::media::LyricsState;
use crate::params::FilterSet;

pub(super) const TABS: [&str; 6] = ["Égaliseur", "Casque", "Presets", "Paroles", "Test", "Réglages"];

/// Nombre de manches d'un test à l'aveugle.
const BLIND_ROUNDS: usize = 5;

/// Test à l'aveugle : A et B sont l'original et la radio, dans un ordre tiré au
/// hasard à chaque manche, à volume égal. On note lequel l'utilisateur préfère.
pub(super) struct BlindTest {
    rng: u64,
    /// La radio est-elle « A » dans cette manche ?
    a_is_radio: bool,
    /// Écoute en cours : 0 = A, 1 = B.
    pub listening: usize,
    /// Pour chaque manche jouée : la radio a-t-elle été préférée ?
    picks: Vec<bool>,
    /// Révélation de la manche qui vient d'être jouée (préféré la radio ?, instant).
    reveal: Option<(bool, f32)>,
    /// Réglages à remettre à la fin.
    saved_radio_on: bool,
    saved_match: bool,
}

impl BlindTest {
    fn next_random(&mut self) -> bool {
        // xorshift64 : largement suffisant pour tirer à pile ou face.
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        self.rng & 1 == 1
    }

    pub fn radio_on(&self) -> bool {
        (self.listening == 0) == self.a_is_radio
    }

    fn finished(&self) -> bool {
        self.picks.len() >= BLIND_ROUNDS && self.reveal.is_none()
    }
}

fn section_title(ui: &mut egui::Ui, title: &str) {
    ui.label(egui::RichText::new(title).color(MUTED).size(12.5));
}

fn note(ui: &mut egui::Ui, s: &str) {
    ui.label(egui::RichText::new(s).color(MUTED).size(12.0));
}

impl RadioApp<'_> {
    pub(super) fn draw_panel(&mut self, ui: &mut egui::Ui) {
        let width = ui.available_width();
        let mut tabs = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(Rect::from_min_size(ui.cursor().min, Vec2::new(width, 34.0)))
                .layout(egui::Layout::left_to_right(egui::Align::Min)),
        );
        if let Some(i) = segmented(&mut tabs, Id::NULL.with("panel_tabs"), Vec2::new(width, 34.0), &TABS, Some(self.core.panel_tab)) {
            self.core.panel_tab = i;
        }
        ui.add_space(46.0);

        let tab = self.core.panel_tab;
        // Chaque onglet glisse légèrement à son apparition.
        let t = ui.ctx().animate_value_with_time(Id::NULL.with("tab_anim"), tab as f32, 0.2);
        let settle = 1.0 - (t - tab as f32).abs().min(1.0);
        ui.multiply_opacity(0.4 + 0.6 * settle);

        egui::ScrollArea::vertical().id_salt("panel_scroll").auto_shrink(false).show(ui, |ui| {
            // Largeur fixe : les textes reviennent à la ligne au lieu de déborder.
            ui.set_width(width - 14.0);
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
            ui.spacing_mut().item_spacing.y = 10.0;
            match tab {
                0 => self.tab_equalizer(ui),
                1 => self.tab_headphone(ui),
                2 => self.tab_presets(ui),
                3 => self.tab_lyrics(ui),
                4 => self.tab_blind_test(ui),
                _ => self.tab_settings(ui),
            }
        });
    }

    fn tab_equalizer(&mut self, ui: &mut egui::Ui) {
        let mut eq = self.core.user_eq.clone();
        let mut changed = false;
        ui.horizontal(|ui| {
            changed |= toggle(ui, "user_eq", &mut eq.enabled);
            ui.label(egui::RichText::new("Égaliseur perso").color(TEXT));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if pill_button(ui, "Remettre à plat", 130.0, false).clicked() {
                    eq.bands.iter_mut().for_each(|b| b.gain_db = 0.0);
                    changed = true;
                }
            });
        });
        let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 230.0), Sense::hover());
        changed |= eq_graph::eq_editor(ui, rect.shrink2(Vec2::new(6.0, 8.0)), &mut eq, &self.spectrum, Id::NULL.with("eq_nodes"));
        note(ui, "Glisse les points ; molette sur un point pour sa largeur ; double-clic pour le remettre à 0.");
        changed |= eq_graph::band_rows(ui, &mut eq);
        if changed {
            self.core.set_user_eq(eq);
        }
    }

    fn tab_headphone(&mut self, ui: &mut egui::Ui) {
        let default_apo = crate::apo::default_config_path();
        if self.core.headphone.bands.is_empty() {
            section_title(ui, "Correction casque");
            ui.label(egui::RichText::new(
                "Importe la correction de ton casque depuis Equalizer APO. Elle s'applique à la toute fin, \
                 sur l'original comme sur la version radio.",
            ).color(TEXT));
            if let Some(path) = &default_apo {
                if pill_button(ui, "Importer depuis Equalizer APO", 230.0, true).clicked() {
                    self.core.import_apo(path);
                }
            }
            note(ui, "Tu peux aussi glisser un fichier de config APO (.txt) sur la fenêtre.");
        } else {
            let mut set = self.core.headphone.clone();
            ui.horizontal(|ui| {
                if toggle(ui, "headphone", &mut set.enabled) {
                    let source = self.core.headphone_source.clone();
                    self.core.set_headphone(set.clone(), source);
                }
                ui.label(egui::RichText::new("Correction casque").color(TEXT));
            });
            // Échelle adaptée à l'amplitude de la correction.
            let peak = (0..=60)
                .map(|i| response_db(&set, 48_000.0, 20.0 * 1000f32.powf(i as f32 / 60.0)).abs())
                .fold(0.0f32, f32::max);
            let range = ((peak / 6.0).ceil() * 6.0).clamp(12.0, 30.0);
            let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 200.0), Sense::hover());
            let axes = Axes { rect: rect.shrink2(Vec2::new(6.0, 8.0)), range_db: range };
            let color = if set.enabled { Color32::from_rgb(0x8f, 0xc8, 0xff) } else { MUTED };
            eq_graph::draw_graph(ui.painter(), &axes, None, &[(&set, color)]);
            note(ui, &format!("{} filtres · préampli {:+.1} dB", set.bands.len(), set.preamp_db));
            if let Some(src) = &self.core.headphone_source {
                note(ui, &format!("Source : {src}"));
            }
            ui.label(
                egui::RichText::new("Pense à désactiver Equalizer APO sur ce casque : sinon la correction s'applique deux fois.")
                    .color(WARM)
                    .size(12.0),
            );
            ui.horizontal(|ui| {
                if let Some(path) = &default_apo {
                    if pill_button(ui, "Réimporter", 110.0, false).clicked() {
                        self.core.import_apo(path);
                    }
                }
                if pill_button(ui, "Retirer", 90.0, false).clicked() {
                    self.core.set_headphone(FilterSet::default(), None);
                    self.core.import_notes.clear();
                }
            });
        }
        if !self.core.import_notes.is_empty() {
            egui::CollapsingHeader::new(egui::RichText::new(format!("{} remarque(s) sur l'import", self.core.import_notes.len())).color(MUTED))
                .id_salt("import_notes")
                .show(ui, |ui| {
                    for n in &self.core.import_notes {
                        note(ui, n);
                    }
                });
        }
    }

    fn tab_presets(&mut self, ui: &mut egui::Ui) {
        let current = self.core.settings.tone();
        let row = |ui: &mut egui::Ui, name: &str, active: bool| -> (bool, bool) {
            let key = Id::NULL.with(("preset_row", name.to_string()));
            let mut apply = false;
            let mut delete = false;
            ui.horizontal(|ui| {
                let dot = if active { accent() } else { TRACK };
                let (r, _) = ui.allocate_exact_size(Vec2::splat(12.0), Sense::hover());
                ui.painter().circle_filled(r.center(), 5.0, dot);
                ui.label(egui::RichText::new(name).color(if active { TEXT } else { MUTED }).size(14.0));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    delete = window_button_id(ui, key.with("del"), WinButton::Close).on_hover_text("Supprimer").clicked();
                    apply = pill_button_id(ui, key.with("apply"), "Appliquer", 96.0, false).clicked();
                });
            });
            (apply, delete)
        };

        section_title(ui, "Mes presets");
        if self.core.custom_presets.is_empty() {
            note(ui, "Aucun pour l'instant : règle les potards puis enregistre-les ici.");
        }
        let mut to_apply = None;
        let mut to_delete = None;
        for (i, p) in self.core.custom_presets.iter().enumerate() {
            let (apply, delete) = row(ui, &p.name, p.tone.close_to(&current));
            if apply {
                to_apply = Some(p.tone);
            }
            if delete {
                to_delete = Some(i);
            }
        }
        if let Some(tone) = to_apply {
            let s = self.core.settings.with_tone(tone);
            self.core.set_settings(s);
        }
        if let Some(i) = to_delete {
            self.core.delete_custom_preset(i);
        }

        ui.add_space(6.0);
        section_title(ui, "Enregistrer les réglages actuels");
        ui.horizontal(|ui| {
            let edit = egui::TextEdit::singleline(&mut self.new_preset_name).hint_text("Nom du preset").desired_width(220.0);
            let response = ui.add(edit);
            let enter = response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if (pill_button(ui, "Enregistrer", 110.0, true).clicked() || enter) && !self.new_preset_name.trim().is_empty() {
                let name = std::mem::take(&mut self.new_preset_name);
                self.core.save_custom_preset(&name);
            }
        });
        note(ui, "Un preset garde les potards de couleur et de dynamique (pas le volume).");
    }

    fn tab_lyrics(&mut self, ui: &mut egui::Ui) {
        if self.demo {
            // Paroles inventées, juste pour voir le rendu sans audio.
            let lines: Vec<LyricLine> = [
                "Première ligne de démonstration",
                "Le texte défile avec le morceau",
                "La ligne en cours prend la couleur d'accent",
                "",
                "Les lignes passées s'effacent doucement",
                "Celles à venir restent lisibles",
                "Et la liste glisse vers le haut",
                "Dernière ligne de la démo",
            ]
            .iter()
            .enumerate()
            .map(|(i, l)| LyricLine { start: i as f32 * 2.0, text: l.to_string(), words: Vec::new() })
            .collect();
            let t = self.time % 16.0;
            self.synced_lyrics(ui, &lines, t);
            return;
        }
        let track = self.core.media.with(|np| np.map(|n| (n.version, n.position_now())));
        let Some((version, position)) = track else {
            note(ui, "Aucune lecture en cours.");
            return;
        };
        match self.core.media.lyrics_for(version) {
            LyricsState::Loading => {
                let dots = ".".repeat(1 + (self.time * 3.0) as usize % 3);
                note(ui, &format!("Recherche des paroles{dots}"));
            }
            LyricsState::NotFound => note(ui, "Pas de paroles trouvées pour ce morceau."),
            LyricsState::Found(lyrics) => match &*lyrics {
                Lyrics::Synced(lines) => self.synced_lyrics(ui, lines, position),
                Lyrics::Plain(lines) => {
                    note(ui, "Paroles non synchronisées.");
                    for l in lines {
                        ui.label(egui::RichText::new(l).color(TEXT).size(14.0));
                    }
                }
            },
        }
        ui.add_space(8.0);
        note(ui, "Paroles : LRCLIB (lrclib.net)");
    }

    /// Paroles qui défilent : la ligne en cours au centre, les autres s'estompent.
    fn synced_lyrics(&mut self, ui: &mut egui::Ui, lines: &[LyricLine], position: f32) {
        let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 440.0), Sense::hover());
        let p = ui.painter().with_clip_rect(rect);
        let current = Lyrics::current_line(lines, position);
        let width = rect.width() - 16.0;

        // Hauteurs réelles des lignes (elles peuvent passer sur deux lignes).
        let galleys: Vec<_> = lines
            .iter()
            .enumerate()
            .map(|(i, l)| {
                let on = Some(i) == current;
                let text = if l.text.is_empty() { "…".to_string() } else { l.text.clone() };
                // Couleur « à remplir » : chaque ligne reçoit la sienne au dessin.
                p.layout(text, FontId::proportional(if on { 19.0 } else { 15.5 }), Color32::PLACEHOLDER, width)
            })
            .collect();
        let gap = 12.0;
        let mut tops = Vec::with_capacity(galleys.len());
        let mut y = 0.0;
        for g in &galleys {
            tops.push(y);
            y += g.size().y + gap;
        }
        let target = current.map_or(0.0, |i| tops[i] + galleys[i].size().y / 2.0);
        self.lyrics_scroll = approach(self.lyrics_scroll, target, 8.0, ui.input(|i| i.stable_dt).min(0.1));

        for (i, g) in galleys.into_iter().enumerate() {
            let y = rect.center().y + tops[i] - self.lyrics_scroll;
            if y + g.size().y < rect.top() || y > rect.bottom() {
                continue;
            }
            let distance = ((y + g.size().y / 2.0 - rect.center().y).abs() / (rect.height() / 2.0)).min(1.0);
            let fade = 1.0 - 0.75 * distance;
            let color = match current {
                Some(c) if c == i => TEXT,
                Some(c) if i < c => MUTED.gamma_multiply(0.7 * fade),
                _ => TEXT.gamma_multiply(0.75 * fade),
            };
            let pos = Pos2::new(rect.left() + 10.0, y);
            if Some(i) == current {
                let center = Pos2::new(rect.left() + 8.0 + g.size().x / 2.0, y + g.size().y / 2.0);
                glow(&p, center, g.size().x.max(80.0) * 0.6, accent(), 0.5);
                // Barre d'accent à gauche de la ligne en cours.
                p.rect_filled(
                    Rect::from_min_size(Pos2::new(rect.left(), y + 2.0), Vec2::new(3.0, g.size().y - 4.0)),
                    CornerRadius::same(2),
                    accent(),
                );
            }
            p.galley(pos, g.clone(), color);
            if Some(i) == current {
                // Karaoké : la partie déjà chantée passe à la couleur d'accent, par-dessus.
                let sung = Lyrics::karaoke_chars(lines, i, position);
                paint_karaoke(&p, pos, &g, sung, accent());
            }
        }
    }

    fn start_blind_test(&mut self) {
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0x9e37_79b9, |d| d.as_nanos() as u64)
            | 1;
        let mut test = BlindTest {
            rng: seed,
            a_is_radio: false,
            listening: 0,
            picks: Vec::new(),
            reveal: None,
            saved_radio_on: self.core.settings.radio_on,
            saved_match: self.core.settings.match_loudness,
        };
        test.a_is_radio = test.next_random();
        self.blind = Some(test);
        self.apply_blind();
    }

    /// Recopie l'écoute en cours du test dans les réglages (volume égal forcé).
    pub(super) fn apply_blind(&mut self) {
        let Some(test) = &self.blind else { return };
        let mut s = self.core.settings;
        s.radio_on = test.radio_on();
        s.match_loudness = true;
        self.core.set_settings(s);
    }

    pub(super) fn stop_blind_test(&mut self) {
        if let Some(test) = self.blind.take() {
            let mut s = self.core.settings;
            s.radio_on = test.saved_radio_on;
            s.match_loudness = test.saved_match;
            self.core.set_settings(s);
        }
    }

    fn tab_blind_test(&mut self, ui: &mut egui::Ui) {
        section_title(ui, "Test à l'aveugle");
        let Some(test) = &self.blind else {
            ui.label(egui::RichText::new(
                "Écoute A et B, puis dis lequel tu préfères. L'un est l'original, l'autre la version radio, \
                 dans un ordre tiré au hasard, et au même volume perçu.",
            ).color(TEXT));
            note(ui, &format!("{BLIND_ROUNDS} manches. Lance un morceau avant de commencer."));
            if !self.core.running() && !self.demo {
                ui.label(egui::RichText::new("Le son est arrêté : démarre-le avec le bouton marche.").color(WARM).size(12.0));
            }
            if pill_button(ui, "Commencer le test", 160.0, true).clicked() {
                self.start_blind_test();
            }
            return;
        };

        // Fin de la révélation : manche suivante (ou fin du test).
        if let Some((_, at)) = test.reveal {
            if self.time - at > 1.6 {
                let test = self.blind.as_mut().expect("test en cours");
                test.reveal = None;
                if test.picks.len() < BLIND_ROUNDS {
                    test.a_is_radio = test.next_random();
                    test.listening = 0;
                    self.apply_blind();
                }
            }
        }
        let Some(test) = &self.blind else { return };

        if test.finished() {
            let radio = test.picks.iter().filter(|p| **p).count();
            let (r, total) = (radio, test.picks.len());
            let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 120.0), Sense::hover());
            let p = ui.painter();
            glow(p, rect.center(), 140.0, accent(), 0.8);
            text(p, rect.center() - Vec2::new(0.0, 16.0), Align2::CENTER_CENTER, &format!("{r} / {total}"), 40.0, accent());
            text(p, rect.center() + Vec2::new(0.0, 26.0), Align2::CENTER_CENTER, "manches où tu as préféré la radio", 13.0, TEXT);
            let verdict = match r {
                r if r * 5 >= total * 4 => "La version radio te plaît nettement plus.",
                r if r * 5 >= total * 3 => "Plutôt la radio, mais ce n'est pas tranché.",
                r if r * 5 >= total * 2 => "Pas de préférence claire : les deux se valent pour toi.",
                _ => "Tu préfères plutôt l'original. Essaie un preset plus doux ?",
            };
            note(ui, verdict);
            ui.horizontal(|ui| {
                if pill_button(ui, "Recommencer", 120.0, true).clicked() {
                    self.stop_blind_test();
                    self.start_blind_test();
                }
                if pill_button(ui, "Terminer", 100.0, false).clicked() {
                    self.stop_blind_test();
                }
            });
            return;
        }

        let round = (test.picks.len() + usize::from(test.reveal.is_none())).min(BLIND_ROUNDS);
        note(ui, &format!("Manche {round} sur {BLIND_ROUNDS} · volume égal activé"));
        // Points de progression.
        let (dots, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 14.0), Sense::hover());
        for k in 0..BLIND_ROUNDS {
            let c = dots.left_center() + Vec2::new(7.0 + k as f32 * 18.0, 0.0);
            let done = k < test.picks.len();
            ui.painter().circle_filled(c, 5.0, if done { accent() } else { TRACK });
        }

        if let Some((picked_radio, at)) = test.reveal {
            // Révélation animée.
            let t = ease_out_cubic((self.time - at) / 0.4);
            let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 120.0), Sense::hover());
            let p = ui.painter();
            glow(p, rect.center(), 120.0 * t, accent(), t);
            let msg = if picked_radio { "Tu as choisi la radio" } else { "Tu as choisi l'original" };
            text(p, rect.center(), Align2::CENTER_CENTER, msg, 22.0 * (0.8 + 0.2 * t), accent().gamma_multiply(t));
            return;
        }

        let listening = test.listening;
        let mut slot = ui.new_child(
            egui::UiBuilder::new()
                .scope_id(Id::NULL.with("blind_ab_slot"))
                .max_rect(Rect::from_min_size(ui.cursor().min, Vec2::new(ui.available_width(), 56.0)))
                .layout(egui::Layout::left_to_right(egui::Align::Min)),
        );
        let w = ui.available_width();
        if let Some(i) = segmented(&mut slot, Id::NULL.with("blind_ab"), Vec2::new(w, 56.0), &["A", "B"], Some(listening)) {
            if let Some(test) = &mut self.blind {
                test.listening = i;
            }
            self.apply_blind();
        }
        ui.add_space(66.0);
        note(ui, "Passe de A à B autant que tu veux, puis choisis :");
        let mut pick = None;
        ui.horizontal(|ui| {
            let half = (ui.available_width() - 8.0) / 2.0;
            if pill_button(ui, "Je préfère A", half, false).clicked() {
                pick = Some(0);
            }
            if pill_button(ui, "Je préfère B", half, false).clicked() {
                pick = Some(1);
            }
        });
        if let Some(choice) = pick {
            let time = self.time;
            if let Some(test) = &mut self.blind {
                let picked_radio = (choice == 0) == test.a_is_radio;
                test.picks.push(picked_radio);
                test.reveal = Some((picked_radio, time));
            }
        }
        ui.add_space(6.0);
        if pill_button(ui, "Abandonner", 110.0, false).clicked() {
            self.stop_blind_test();
        }
    }

    fn tab_settings(&mut self, ui: &mut egui::Ui) {
        let width = ui.available_width();
        let mut restart = false;
        let mut new_output = None;
        section_title(ui, "Audio");
        egui::Grid::new("devices").num_columns(2).spacing([12.0, 10.0]).show(ui, |ui| {
            let core = &mut *self.core;
            ui.label(egui::RichText::new("Entrée").color(MUTED));
            let current = core.sel_in.map_or_else(|| "—".into(), |i| core.inputs[i].name.clone());
            egui::ComboBox::from_id_salt("input").width(width - 110.0).selected_text(current).show_ui(ui, |ui| {
                for (i, d) in core.inputs.iter().enumerate() {
                    restart |= ui.selectable_value(&mut core.sel_in, Some(i), &d.name).changed();
                }
            });
            ui.end_row();
            ui.label(egui::RichText::new("Sortie").color(MUTED));
            let current = core.sel_out.map_or_else(|| "—".into(), |i| core.outputs[i].name.clone());
            egui::ComboBox::from_id_salt("output").width(width - 110.0).selected_text(current).show_ui(ui, |ui| {
                for (i, d) in core.outputs.iter().enumerate() {
                    if ui.selectable_label(core.sel_out == Some(i), &d.name).clicked() && core.sel_out != Some(i) {
                        new_output = Some(i);
                    }
                }
            });
            ui.end_row();
        });
        if let Some(i) = new_output {
            self.core.switch_output(i);
        }
        if pill_button(ui, "Actualiser la liste", 160.0, false).clicked() {
            self.core.refresh_devices();
            restart = true;
        }
        if restart {
            self.core.start();
        }
        ui.horizontal(|ui| {
            let mut on = self.core.follow_default;
            if toggle(ui, "follow_default", &mut on) {
                self.core.set_follow_default(on);
            }
            ui.label(egui::RichText::new("Suivre la sortie par défaut du système").color(TEXT));
        });
        ui.horizontal(|ui| {
            let mut on = self.core.per_output;
            if toggle(ui, "per_output", &mut on) {
                self.core.set_per_output(on);
            }
            ui.label(egui::RichText::new("Réglages séparés par sortie").color(TEXT));
        });
        note(ui, "Casque et enceintes gardent chacun leur preset, leur égaliseur et leur correction casque.");

        ui.add_space(6.0);
        section_title(ui, "Volume auto");
        let mut s = self.core.settings;
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("Cible").color(TEXT));
            let slider = egui::Slider::new(&mut s.agc_target_lufs, -24.0..=-8.0).step_by(0.5).suffix(" LUFS");
            if ui.add(slider).changed() {
                self.core.set_settings(s);
            }
        });
        note(ui, "−16 LUFS : niveau courant du streaming. Plus haut = plus fort et plus compressé.");

        ui.add_space(6.0);
        section_title(ui, "Loudness");
        ui.horizontal(|ui| {
            let mut s = self.core.settings;
            if toggle(ui, "loudness", &mut s.loudness) {
                self.core.set_settings(s);
            }
            ui.label(egui::RichText::new("Loudness automatique").color(TEXT));
        });
        if cfg!(windows) {
            note(ui, "À bas volume, l'oreille perd les graves et les aigus : Radio FX les remonte selon le volume de Windows.");
            if self.core.settings.loudness {
                let volume = self.core.params.system_volume_db.get();
                let (bass, treble) = crate::dsp::RadioChain::loudness_for(volume);
                note(ui, &format!("Volume Windows {volume:.0} dB → graves {bass:+.1} dB, aigus {treble:+.1} dB"));
            }
        } else {
            note(ui, "Disponible sur Windows (le volume du système n'est pas lisible ici).");
        }

        ui.add_space(6.0);
        section_title(ui, "Apparence");
        self.draw_accent_picker(ui);
        if cfg!(windows) {
            ui.horizontal(|ui| {
                let mut on = self.core.translucent;
                if toggle(ui, "translucent", &mut on) {
                    self.core.set_translucent(on);
                }
                ui.label(egui::RichText::new("Fond transparent flou").color(TEXT));
            });
            note(ui, "Effet calculé par Windows lui-même : il ne consomme presque rien.");
        }

        if platform::SUPPORTS_TRAY {
            ui.add_space(6.0);
            section_title(ui, "Windows");
            ui.horizontal(|ui| {
                let mut on = self.core.autostart;
                if toggle(ui, "autostart", &mut on) {
                    self.core.set_autostart(on);
                }
                ui.label(egui::RichText::new("Lancer avec Windows").color(TEXT));
            });
            note(ui, &format!(
                "{} bascule entre Original et Radio. Fermer la fenêtre laisse Radio FX actif dans la zone de notification.",
                platform::HOTKEY_LABEL
            ));
        }

        ui.add_space(6.0);
        section_title(ui, "Version");
        let update_text = match self.core.updater.state() {
            UpdateState::Checking => "recherche de mise à jour…".to_string(),
            UpdateState::UpToDate => "à jour".to_string(),
            UpdateState::Available { .. } => "mise à jour disponible".to_string(),
            UpdateState::Downloading => "téléchargement…".to_string(),
            UpdateState::Installed => "redémarrage…".to_string(),
            UpdateState::Unavailable(e) => format!("mises à jour indisponibles : {e}"),
            UpdateState::Failed(e) => format!("échec de la mise à jour : {e}"),
        };
        note(ui, &format!("{} · {update_text}", updater::short_commit()));
        if pill_button(ui, "Quitter Radio FX", 150.0, false).clicked() {
            self.core.quit = true;
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }
}

/// Peint, par-dessus la ligne, les `sung` premiers caractères dans `color`,
/// rangée par rangée (la ligne peut passer sur plusieurs rangées).
fn paint_karaoke(p: &egui::Painter, pos: Pos2, galley: &std::sync::Arc<egui::Galley>, sung: f32, color: Color32) {
    let mut remaining = sung;
    for row in &galley.rows {
        if remaining <= 0.0 {
            break;
        }
        let glyphs = &row.row.glyphs;
        let n = glyphs.len() as f32;
        let row_rect = row.rect().translate(pos.to_vec2());
        let x = if remaining >= n {
            row_rect.right()
        } else {
            // Position dans la rangée, avec une interpolation à l'intérieur du glyphe.
            let k = remaining.floor() as usize;
            let g = &glyphs[k];
            row_rect.left() + g.pos.x + g.advance_width * remaining.fract()
        };
        let clip = Rect::from_min_max(row_rect.min - Vec2::new(2.0, 2.0), Pos2::new(x, row_rect.bottom() + 2.0));
        p.with_clip_rect(clip.intersect(p.clip_rect())).galley(pos, galley.clone(), color);
        remaining -= n;
    }
}
