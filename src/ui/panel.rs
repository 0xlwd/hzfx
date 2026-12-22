//! Panneau latéral à onglets : égaliseur, casque, presets, paroles, réglages.

use super::eq_graph::{self, Axes};
use super::*;
use crate::dsp::filters::response_db;
use crate::lyrics::{LyricLine, Lyrics};
use crate::media::LyricsState;
use crate::params::{CrossfeedMode, FilterSet};

pub(super) const TABS: [&str; 6] = ["EQ", "Phones", "Presets", "Lyrics", "Test", "Settings"];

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
        let t = super::animate_eased(ui.ctx(), Id::NULL.with("tab_anim"), tab as f32, 0.25);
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
            ui.label(egui::RichText::new("Custom EQ").color(TEXT));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if pill_button(ui, "Reset to flat", 130.0, false).clicked() {
                    eq.bands.iter_mut().for_each(|b| b.gain_db = 0.0);
                    changed = true;
                }
            });
        });
        let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 230.0), Sense::hover());
        changed |= eq_graph::eq_editor(ui, rect.shrink2(Vec2::new(6.0, 8.0)), &mut eq, &self.spectrum, Id::NULL.with("eq_nodes"));
        note(ui, "Drag the points. Scroll on a point to change its width, double-click to reset it.");
        changed |= eq_graph::band_rows(ui, &mut eq);
        if changed {
            self.core.set_user_eq(eq);
        }
    }

    fn tab_headphone(&mut self, ui: &mut egui::Ui) {
        let default_apo = crate::apo::default_config_path();
        if self.core.headphone.bands.is_empty() {
            section_title(ui, "Headphone correction");
            ui.label(egui::RichText::new(
                "Import your headphone correction from Equalizer APO. It's applied at the very end, \
                 to both the original and the radio sound.",
            ).color(TEXT));
            if let Some(path) = &default_apo
                && pill_button(ui, "Import from Equalizer APO", 230.0, true).clicked() {
                    self.core.import_apo(path);
                }
            note(ui, "You can also drop an APO config file (.txt) on the window.");
        } else {
            let mut set = self.core.headphone.clone();
            ui.horizontal(|ui| {
                if toggle(ui, "headphone", &mut set.enabled) {
                    let source = self.core.headphone_source.clone();
                    self.core.set_headphone(set.clone(), source);
                }
                ui.label(egui::RichText::new("Headphone correction").color(TEXT));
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
            note(ui, &format!("{} filters · preamp {:+.1} dB", set.bands.len(), set.preamp_db));
            if let Some(src) = &self.core.headphone_source {
                note(ui, &format!("Source: {src}"));
            }
            ui.label(
                egui::RichText::new("Turn off Equalizer APO for these headphones, or the correction is applied twice.")
                    .color(WARM)
                    .size(12.0),
            );
            ui.horizontal(|ui| {
                if let Some(path) = &default_apo
                    && pill_button(ui, "Re-import", 110.0, false).clicked() {
                        self.core.import_apo(path);
                    }
                if pill_button(ui, "Remove", 90.0, false).clicked() {
                    self.core.set_headphone(FilterSet::default(), None);
                    self.core.import_notes.clear();
                }
            });
        }
        if !self.core.import_notes.is_empty() {
            egui::CollapsingHeader::new(egui::RichText::new(format!("{} import note(s)", self.core.import_notes.len())).color(MUTED))
                .id_salt("import_notes")
                .show(ui, |ui| {
                    for n in &self.core.import_notes {
                        note(ui, n);
                    }
                });
        }
        ui.add_space(10.0);
        section_title(ui, "Crossfeed");
        let labels = CrossfeedMode::ALL.map(|m| m.label());
        let current = self.core.settings.crossfeed;
        let w = ui.available_width().min(360.0);
        if let Some(i) = segmented(ui, Id::NULL.with("crossfeed"), Vec2::new(w, 32.0), &labels, Some(current.index() as usize)) {
            let mut s = self.core.settings;
            s.crossfeed = CrossfeedMode::from_index(i as u8);
            self.core.set_settings(s);
        }
        note(
            ui,
            match current {
                CrossfeedMode::Off => "Each ear only hears its own channel: very wide stereo, sound inside your head.",
                CrossfeedMode::Light => "A little of the other channel in the bass. Subtle, keeps the stereo wide.",
                CrossfeedMode::Natural => "Each ear gets some of the other channel, like with speakers. Less tiring on long sessions and on old, very wide mixes.",
                CrossfeedMode::Speakers => "Like two speakers in front of you: more of the other channel, the small delay between ears and a hint of room. The sound moves out of your head.",
            },
        );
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
                    delete = window_button_id(ui, key.with("del"), WinButton::Close).on_hover_text("Delete").clicked();
                    apply = pill_button_id(ui, key.with("apply"), "Apply", 96.0, false).clicked();
                });
            });
            (apply, delete)
        };

        section_title(ui, "My presets");
        if self.core.custom_presets.is_empty() {
            note(ui, "None yet. Set the knobs, then save them here.");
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
        section_title(ui, "Save the current settings");
        ui.horizontal(|ui| {
            let edit = egui::TextEdit::singleline(&mut self.new_preset_name).hint_text("Preset name").desired_width(220.0);
            let response = ui.add(edit);
            let enter = response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if (pill_button(ui, "Save", 110.0, true).clicked() || enter) && !self.new_preset_name.trim().is_empty() {
                let name = std::mem::take(&mut self.new_preset_name);
                self.core.save_custom_preset(&name);
            }
        });
        note(ui, "A preset keeps the tone and dynamics knobs, not the volume.");
    }

    fn tab_lyrics(&mut self, ui: &mut egui::Ui) {
        if self.demo {
            // Paroles inventées, juste pour voir le rendu sans audio.
            let lines: Vec<LyricLine> = [
                "First demo line",
                "The text scrolls with the song",
                "The current line takes the accent color",
                "",
                "Past lines slowly fade out",
                "Upcoming ones stay readable",
                "And the list slides up",
                "Last line of the demo",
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
            note(ui, "Nothing is playing.");
            return;
        };
        match self.core.media.lyrics_for(version) {
            LyricsState::Idle | LyricsState::Loading => {
                let dots = ".".repeat(1 + (self.time * 3.0) as usize % 3);
                note(ui, &format!("Looking for lyrics{dots}"));
            }
            LyricsState::NotFound => note(ui, "No lyrics found for this song."),
            LyricsState::Found(lyrics) => match &*lyrics {
                Lyrics::Synced(lines) => self.synced_lyrics(ui, lines, position),
                Lyrics::Plain(lines) => {
                    note(ui, "These lyrics aren't synced.");
                    for l in lines {
                        ui.label(egui::RichText::new(l).color(TEXT).size(14.0));
                    }
                }
            },
        }
        ui.add_space(8.0);
        note(ui, "Lyrics: LRCLIB (lrclib.net)");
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
        section_title(ui, "Blind test");
        let Some(test) = &self.blind else {
            ui.label(egui::RichText::new(
                "Listen to A and B, then pick the one you prefer. One is the original, the other the radio \
                 version, in random order and at the same perceived volume.",
            ).color(TEXT));
            note(ui, &format!("{BLIND_ROUNDS} rounds. Play a song before you start."));
            if !self.core.running() && !self.demo {
                ui.label(egui::RichText::new("Sound is off. Turn it on with the power button.").color(WARM).size(12.0));
            }
            if pill_button(ui, "Start the test", 160.0, true).clicked() {
                self.start_blind_test();
            }
            return;
        };

        // Fin de la révélation : manche suivante (ou fin du test).
        if let Some((_, at)) = test.reveal
            && self.time - at > 1.6 {
                let test = self.blind.as_mut().expect("blind test running");
                test.reveal = None;
                if test.picks.len() < BLIND_ROUNDS {
                    test.a_is_radio = test.next_random();
                    test.listening = 0;
                    self.apply_blind();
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
            text(p, rect.center() + Vec2::new(0.0, 26.0), Align2::CENTER_CENTER, "rounds where you preferred the radio", 13.0, TEXT);
            let verdict = match r {
                r if r * 5 >= total * 4 => "You clearly prefer the radio version.",
                r if r * 5 >= total * 3 => "You lean toward the radio, but it's close.",
                r if r * 5 >= total * 2 => "No clear preference: both sound as good to you.",
                _ => "You lean toward the original. Try a softer preset?",
            };
            note(ui, verdict);
            ui.horizontal(|ui| {
                if pill_button(ui, "Try again", 120.0, true).clicked() {
                    self.stop_blind_test();
                    self.start_blind_test();
                }
                if pill_button(ui, "Done", 100.0, false).clicked() {
                    self.stop_blind_test();
                }
            });
            return;
        }

        let round = (test.picks.len() + usize::from(test.reveal.is_none())).min(BLIND_ROUNDS);
        note(ui, &format!("Round {round} of {BLIND_ROUNDS} · match volume on"));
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
            let msg = if picked_radio { "You picked the radio" } else { "You picked the original" };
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
        note(ui, "Switch between A and B as much as you like, then choose:");
        let mut pick = None;
        ui.horizontal(|ui| {
            let half = (ui.available_width() - 8.0) / 2.0;
            if pill_button(ui, "I prefer A", half, false).clicked() {
                pick = Some(0);
            }
            if pill_button(ui, "I prefer B", half, false).clicked() {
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
        if pill_button(ui, "Give up", 110.0, false).clicked() {
            self.stop_blind_test();
        }
    }

    fn tab_settings(&mut self, ui: &mut egui::Ui) {
        let width = ui.available_width();
        let mut restart = false;
        let mut new_output = None;
        let mut switch_direct = None;
        section_title(ui, "Audio");
        egui::Grid::new("devices").num_columns(2).spacing([12.0, 10.0]).show(ui, |ui| {
            let core = &mut *self.core;
            ui.add(egui::Label::new(egui::RichText::new("Input").color(MUTED)).extend());
            let current = if core.direct {
                format!("{} (direct)", core.direct_app_name())
            } else {
                core.sel_in.map_or_else(|| "—".into(), |i| core.inputs[i].name.clone())
            };
            egui::ComboBox::from_id_salt("input").width(width - 110.0).truncate().selected_text(current).show_ui(ui, |ui| {
                // Apps de musique capturées directement (Windows), puis les entrées audio.
                for &(id, name) in &core.direct_choices {
                    let selected = core.direct && core.direct_app == id;
                    if ui.selectable_label(selected, format!("{name} (direct)")).clicked() && !selected {
                        switch_direct = Some(Some(id));
                    }
                }
                for (i, d) in core.inputs.iter().enumerate() {
                    if ui.selectable_label(!core.direct && core.sel_in == Some(i), &d.name).clicked() {
                        core.sel_in = Some(i);
                        if core.direct {
                            switch_direct = Some(None);
                        } else {
                            restart = true;
                        }
                    }
                }
            });
            ui.end_row();
            ui.add(egui::Label::new(egui::RichText::new("Output").color(MUTED)).extend());
            let current = core.sel_out.map_or_else(|| "—".into(), |i| core.outputs[i].name.clone());
            egui::ComboBox::from_id_salt("output").width(width - 110.0).truncate().selected_text(current).show_ui(ui, |ui| {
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
        if let Some(app) = switch_direct {
            self.core.set_direct(app);
        }
        #[cfg(windows)]
        if self.core.direct {
            match self.core.direct_status() {
                Some(st) => {
                    note(ui, &st.text);
                    if st.capturing {
                        note(ui, &format!("Raw capture peak: {:.0} dBFS (before compensation)", st.raw_peak_db));
                        let dropouts = self.core.meters.underruns.load(std::sync::atomic::Ordering::Relaxed);
                        note(ui, &format!("Output dropouts since launch: {dropouts}"));
                    }
                }
                None => note(ui, "Direct capture is off (the sound is stopped)."),
            }
            let app = self.core.direct_app_name();
            note(
                ui,
                &format!(
                    "Radio FX captures {app} directly, without a virtual cable. It lowers {app} by 60 dB \
                     in the Windows mixer (inaudible) and compensates in the capture. Other music apps \
                     show up in the list while they run (Refresh the list)."
                ),
            );
        }
        if pill_button(ui, "Refresh the list", 160.0, false).clicked() {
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
            ui.label(egui::RichText::new("Follow the system default output").color(TEXT));
        });
        ui.horizontal(|ui| {
            let mut on = self.core.per_output;
            if toggle(ui, "per_output", &mut on) {
                self.core.set_per_output(on);
            }
            ui.label(egui::RichText::new("Separate settings per output").color(TEXT));
        });
        note(ui, "Headphones and speakers each keep their own preset, EQ and headphone correction.");

        ui.add_space(6.0);
        section_title(ui, "Auto volume");
        let mut s = self.core.settings;
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("Target").color(TEXT));
            let slider = egui::Slider::new(&mut s.agc_target_lufs, -24.0..=-8.0).step_by(0.5).suffix(" LUFS");
            if ui.add(slider).changed() {
                self.core.set_settings(s);
            }
        });
        note(
            ui,
            "−16 LUFS is the usual streaming level. Higher means louder and more compressed. \
             Radio FX remembers the level of each song, so the next play starts at the right volume.",
        );

        ui.add_space(6.0);
        section_title(ui, "Loudness");
        ui.horizontal(|ui| {
            let mut s = self.core.settings;
            if toggle(ui, "loudness", &mut s.loudness) {
                self.core.set_settings(s);
            }
            ui.label(egui::RichText::new("Auto loudness").color(TEXT));
        });
        if cfg!(windows) {
            note(ui, "At low volume, your ears lose bass and treble. Radio FX brings them back based on the Windows and music app volumes.");
            if self.core.settings.loudness {
                let app = crate::params::app_volume().max(0.01);
                let volume = self.core.params.system_volume_db.get() + 20.0 * app.log10();
                let (bass, treble) = crate::dsp::RadioChain::loudness_for(volume);
                note(ui, &format!("Volume {volume:.0} dB → bass {bass:+.1} dB, treble {treble:+.1} dB"));
            }
        } else {
            note(ui, "Windows only (the system volume can't be read here).");
        }

        ui.add_space(6.0);
        section_title(ui, "Night");
        ui.horizontal(|ui| {
            let mut s = self.core.settings;
            if toggle(ui, "night_auto", &mut s.night_auto) {
                self.core.set_settings(s);
                self.core.night_settings_changed();
            }
            ui.label(egui::RichText::new("Night preset at night").color(TEXT));
        });
        ui.horizontal(|ui| {
            let mut s = self.core.settings;
            ui.label(egui::RichText::new("From").color(MUTED));
            let a = ui.add_enabled(s.night_auto, hour_value(&mut s.night_start));
            ui.label(egui::RichText::new("to").color(MUTED));
            let b = ui.add_enabled(s.night_auto, hour_value(&mut s.night_end));
            if a.changed() || b.changed() {
                self.core.set_settings(s);
                self.core.night_settings_changed();
            }
        });
        note(ui, "Switches to the Night preset in this time range, then back to your preset in the morning.");

        ui.add_space(6.0);
        section_title(ui, "Appearance");
        self.draw_accent_picker(ui);
        if cfg!(windows) {
            ui.horizontal(|ui| {
                let mut on = self.core.translucent;
                if toggle(ui, "translucent", &mut on) {
                    self.core.set_translucent(on);
                }
                ui.label(egui::RichText::new("Blurred transparent background").color(TEXT));
            });
            note(ui, "Windows draws this effect itself, so it costs almost nothing.");
        }

        if platform::SUPPORTS_TRAY {
            ui.add_space(6.0);
            section_title(ui, "Windows");
            ui.horizontal(|ui| {
                let mut on = self.core.autostart;
                if toggle(ui, "autostart", &mut on) {
                    self.core.set_autostart(on);
                }
                ui.label(egui::RichText::new("Launch with Windows").color(TEXT));
            });
            note(ui, &format!(
                "{} switches between Original and Radio. Closing the window keeps Radio FX running in the system tray.",
                platform::HOTKEY_LABEL
            ));
        }

        ui.add_space(6.0);
        section_title(ui, "Shortcuts");
        note(ui, "Space plays or pauses, ← and → change song, O switches between Original and Radio.");

        ui.add_space(6.0);
        section_title(ui, "Version");
        let update_text = match self.core.updater.state() {
            UpdateState::Checking => "checking for updates…".to_string(),
            UpdateState::UpToDate => "up to date".to_string(),
            UpdateState::Available { .. } => "update available".to_string(),
            UpdateState::Downloading => "downloading…".to_string(),
            UpdateState::Installed => "restarting…".to_string(),
            UpdateState::Unavailable(e) => format!("updates unavailable: {e}"),
            UpdateState::Failed(e) => format!("update failed: {e}"),
        };
        let channel = if updater::CHANNEL == "latest" { String::new() } else { format!(" · {} build", updater::CHANNEL) };
        note(ui, &format!("{}{channel} · {update_text}", updater::short_commit()));
        if let Some(previous) = self.core.updater.previous().map(str::to_owned)
            && pill_button(ui, "Go back to the previous version", 250.0, false).on_hover_text(previous).clicked()
        {
            self.core.updater.go_back();
        }
        if pill_button(ui, "Quit Radio FX", 150.0, false).clicked() {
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

/// Heure de 0 à 23, affichée « 23:00 ».
fn hour_value(h: &mut u8) -> egui::DragValue<'_> {
    egui::DragValue::new(h).range(0..=23).speed(0.1).custom_formatter(|v, _| format!("{:02}:00", v as u8))
}
