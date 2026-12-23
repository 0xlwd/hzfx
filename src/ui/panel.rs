//! Side panel with tabs: equalizer, headphones, presets, lyrics, settings.

use super::eq_graph::{self, Axes};
use super::fields::{dropdown, slider, text_field, value_field, FIELD_H, SMALL_FIELD_H};
use super::*;
use crate::dsp::filters::response_db;
use crate::lyrics::{LyricLine, Lyrics};
use crate::media::LyricsState;
use crate::params::{CrossfeedMode, FilterSet};

pub(super) const TABS: [&str; 5] = ["EQ", "Phones", "Presets", "Lyrics", "Settings"];

fn section_title(ui: &mut egui::Ui, title: &str) {
    ui.label(egui::RichText::new(title).color(TEXT).size(TITLE));
}

/// Title of a section after another one, set apart from it.
fn next_section(ui: &mut egui::Ui, title: &str) {
    ui.add_space(16.0);
    section_title(ui, title);
}

/// Explanation of the setting just above, close to it.
fn hint(ui: &mut egui::Ui, s: &str) {
    ui.add_space(-5.0);
    note(ui, s);
}

fn note(ui: &mut egui::Ui, s: &str) {
    ui.label(egui::RichText::new(s).color(MUTED).size(SMALL));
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
        // Each tab slides in slightly when it appears.
        let t = super::animate_eased(ui.ctx(), Id::NULL.with("tab_anim"), tab as f32, 0.25);
        let settle = 1.0 - (t - tab as f32).abs().min(1.0);
        ui.multiply_opacity(0.4 + 0.6 * settle);

        egui::ScrollArea::vertical().id_salt("panel_scroll").auto_shrink(false).show(ui, |ui| {
            // Fixed width: texts wrap instead of overflowing.
            ui.set_width(width - 14.0);
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
            ui.spacing_mut().item_spacing.y = 10.0;
            match tab {
                0 => self.tab_equalizer(ui),
                1 => self.tab_headphone(ui),
                2 => self.tab_presets(ui),
                3 => self.tab_lyrics(ui),
                _ => self.tab_settings(ui),
            }
        });
    }

    fn tab_equalizer(&mut self, ui: &mut egui::Ui) {
        let mut eq = self.core.user_eq.clone();
        let mut changed = false;
        ui.horizontal(|ui| {
            ui.set_min_height(FIELD_H);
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
        note(ui, "Scroll on a point to change its width, double-click to reset it.");
        changed |= eq_graph::band_rows(ui, &mut eq);
        if changed {
            self.core.set_user_eq(eq);
        }
    }

    fn tab_headphone(&mut self, ui: &mut egui::Ui) {
        let default_apo = crate::apo::default_config_path();
        if self.core.headphone.bands.is_empty() {
            section_title(ui, "Headphone correction");
            if let Some(path) = &default_apo {
                if pill_button(ui, "Import from Equalizer APO", 230.0, true).clicked() {
                    self.core.import_apo(path);
                }
            } else {
                ui.label(egui::RichText::new("Drop an Equalizer APO config file (.txt) on the window to import it.").color(TEXT));
            }
            note(ui, "The correction also applies when the radio sound is off.");
        } else {
            let mut set = self.core.headphone.clone();
            ui.horizontal(|ui| {
                if toggle(ui, "headphone", &mut set.enabled) {
                    let source = self.core.headphone_source.clone();
                    self.core.set_headphone(set.clone(), source);
                }
                ui.label(egui::RichText::new("Headphone correction").color(TEXT));
            });
            // Scale adapted to the size of the correction.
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
                    .size(SMALL),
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
        next_section(ui, "Crossfeed");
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
                CrossfeedMode::Off => "Each ear only hears its own side.",
                CrossfeedMode::Light => "Each ear also hears a little of the other side. The stereo stays wide.",
                CrossfeedMode::Natural => "Each ear hears more of the other side, which is less tiring over long sessions.",
                CrossfeedMode::Speakers => "The music seems to come from two speakers in front of you.",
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
                ui.set_min_height(FIELD_H);
                let dot = if active { accent() } else { TRACK };
                let (r, _) = ui.allocate_exact_size(Vec2::splat(12.0), Sense::hover());
                ui.painter().circle_filled(r.center(), 5.0, dot);
                ui.label(egui::RichText::new(name).color(if active { TEXT } else { MUTED }));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    delete = window_button_id(ui, key.with("del"), WinButton::Close).on_hover_text("Delete").clicked();
                    apply = pill_button_id(ui, key.with("apply"), "Apply", 96.0, false).clicked();
                });
            });
            (apply, delete)
        };

        section_title(ui, "My presets");
        if self.core.custom_presets.is_empty() {
            note(ui, "No presets yet.");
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

        next_section(ui, "Save the current settings");
        ui.horizontal(|ui| {
            let width = ui.available_width() - 110.0 - ui.spacing().item_spacing.x;
            let response = text_field(ui, Id::NULL.with("preset_name"), &mut self.new_preset_name, "Preset name", width);
            let enter = response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if (pill_button(ui, "Save", 110.0, true).clicked() || enter) && !self.new_preset_name.trim().is_empty() {
                let name = std::mem::take(&mut self.new_preset_name);
                self.core.save_custom_preset(&name);
            }
        });
        hint(ui, "The volume isn't saved with the preset.");
    }

    fn tab_lyrics(&mut self, ui: &mut egui::Ui) {
        if self.demo {
            // Made-up lyrics, just to see the result without audio.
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
                        ui.label(egui::RichText::new(l).color(TEXT).size(TITLE));
                    }
                }
            },
        }
        ui.add_space(8.0);
        note(ui, "Lyrics from LRCLIB");
    }

    /// Scrolling lyrics: the current line in the center, the others fade out.
    fn synced_lyrics(&mut self, ui: &mut egui::Ui, lines: &[LyricLine], position: f32) {
        let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 440.0), Sense::hover());
        let p = ui.painter().with_clip_rect(rect);
        let current = Lyrics::current_line(lines, position);
        let width = rect.width() - 16.0;

        // Actual line heights (they can wrap onto two rows).
        let galleys: Vec<_> = lines
            .iter()
            .enumerate()
            .map(|(i, l)| {
                let on = Some(i) == current;
                let text = if l.text.is_empty() { "…".to_string() } else { l.text.clone() };
                // Placeholder color: each line gets its own when drawn.
                p.layout(text, FontId::proportional(if on { 19.0 } else { TITLE }), Color32::PLACEHOLDER, width)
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
                // Accent bar on the left of the current line.
                p.rect_filled(
                    Rect::from_min_size(Pos2::new(rect.left(), y + 2.0), Vec2::new(3.0, g.size().y - 4.0)),
                    CornerRadius::same(2),
                    accent(),
                );
            }
            p.galley(pos, g.clone(), color);
            if Some(i) == current {
                // Karaoke: the part already sung takes the accent color, on top.
                let sung = Lyrics::karaoke_chars(lines, i, position);
                paint_karaoke(&p, pos, &g, sung, accent());
            }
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
            let size = Vec2::new(width - 62.0, FIELD_H);
            ui.add(egui::Label::new(egui::RichText::new("Input").color(MUTED)).extend());
            let current = if core.direct {
                format!("{} (direct)", core.direct_app_name())
            } else {
                core.sel_in.map_or_else(|| "—".into(), |i| core.inputs[i].name.clone())
            };
            // Music apps captured directly (Windows), then the audio inputs.
            let apps = core.direct_choices.len();
            let items: Vec<String> =
                core.direct_choices.iter().map(|(_, name)| format!("{name} (direct)")).chain(core.inputs.iter().map(|d| d.name.clone())).collect();
            let selected = if core.direct {
                core.direct_choices.iter().position(|c| c.0 == core.direct_app)
            } else {
                core.sel_in.map(|i| apps + i)
            };
            if let Some(k) = dropdown(ui, Id::NULL.with("input"), size, &current, &items, selected).filter(|&k| selected != Some(k)) {
                if k < apps {
                    switch_direct = Some(Some(core.direct_choices[k].0));
                } else {
                    core.sel_in = Some(k - apps);
                    if core.direct {
                        switch_direct = Some(None);
                    } else {
                        restart = true;
                    }
                }
            }
            ui.end_row();
            ui.add(egui::Label::new(egui::RichText::new("Output").color(MUTED)).extend());
            let current = core.sel_out.map_or_else(|| "—".into(), |i| core.outputs[i].name.clone());
            let items: Vec<String> = core.outputs.iter().map(|d| d.name.clone()).collect();
            new_output = dropdown(ui, Id::NULL.with("output"), size, &current, &items, core.sel_out).filter(|&i| core.sel_out != Some(i));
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
            if let Some(status) = self.core.direct_status() {
                hint(ui, &status);
            }
            hint(ui, "Other music apps appear in the list when they're running.");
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
        hint(ui, "Each output keeps its own preset, EQ and headphone correction.");

        next_section(ui, "Auto volume");
        let mut s = self.core.settings;
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("Target").color(TEXT));
            let w = ui.available_width() - 92.0;
            let default = Settings::default().agc_target_lufs;
            if slider(ui, Id::NULL.with("agc_target"), w, &mut s.agc_target_lufs, -24.0..=-8.0, 0.5, default) {
                self.core.set_settings(s);
            }
            let (rect, _) = ui.allocate_exact_size(ui.available_size_before_wrap().min(Vec2::new(84.0, 20.0)), Sense::hover());
            number(ui.painter(), rect.right_center(), Align2::RIGHT_CENTER, &format!("{:.1} LUFS", s.agc_target_lufs), CAPTION, VALUE);
        });
        hint(
            ui,
            "The level of every song. Higher is louder and more compressed.",
        );

        next_section(ui, "Loudness");
        ui.horizontal(|ui| {
            let mut s = self.core.settings;
            if toggle(ui, "loudness", &mut s.loudness) {
                self.core.set_settings(s);
            }
            ui.label(egui::RichText::new("Auto loudness").color(TEXT));
        });
        if cfg!(windows) {
            hint(ui, "Adds the bass and treble your ears lose at low volume.");
            if self.core.settings.loudness {
                let app = crate::params::app_volume().max(0.01);
                let volume = self.core.params.system_volume_db.get() + 20.0 * app.log10();
                let (bass, treble) = crate::dsp::RadioChain::loudness_for(volume);
                hint(ui, &format!("Right now: bass {bass:+.1} dB, treble {treble:+.1} dB"));
            }
        } else {
            hint(ui, "Only available on Windows.");
        }

        next_section(ui, "Night");
        ui.horizontal(|ui| {
            let mut s = self.core.settings;
            if toggle(ui, "night_auto", &mut s.night_auto) {
                self.core.set_settings(s);
                self.core.night_settings_changed();
            }
            ui.label(egui::RichText::new("Switch to the Night preset at night").color(TEXT));
        });
        ui.horizontal(|ui| {
            ui.set_min_height(SMALL_FIELD_H);
            let mut s = self.core.settings;
            ui.label(egui::RichText::new("From").color(MUTED));
            let a = value_field(ui, 62.0, s.night_auto, hour_value(&mut s.night_start));
            ui.label(egui::RichText::new("to").color(MUTED));
            let b = value_field(ui, 62.0, s.night_auto, hour_value(&mut s.night_end));
            if a.changed() || b.changed() {
                self.core.set_settings(s);
                self.core.night_settings_changed();
            }
        });
        hint(ui, "Your own preset comes back in the morning.");

        next_section(ui, "Appearance");
        self.draw_accent_picker(ui);
        if cfg!(windows) {
            ui.horizontal(|ui| {
                let mut on = self.core.translucent;
                if toggle(ui, "translucent", &mut on) {
                    self.core.set_translucent(on);
                }
                ui.label(egui::RichText::new("Blurred transparent background").color(TEXT));
            });
        }

        if platform::SUPPORTS_TRAY {
            next_section(ui, "Windows");
            ui.horizontal(|ui| {
                let mut on = self.core.autostart;
                if toggle(ui, "autostart", &mut on) {
                    self.core.set_autostart(on);
                }
                ui.label(egui::RichText::new("Launch with Windows").color(TEXT));
            });
            hint(ui, "HzFX keeps running in the system tray when you close the window.");
        }

        next_section(ui, "Shortcuts");
        let shortcuts = [("Space", "Play or pause"), ("← →", "Previous or next song"), ("O", "Radio sound on or off")];
        egui::Grid::new("shortcuts").num_columns(2).spacing([16.0, 6.0]).show(ui, |ui| {
            for (keys, action) in shortcuts {
                ui.add(egui::Label::new(egui::RichText::new(keys).color(TEXT).size(SMALL)).extend());
                note(ui, action);
                ui.end_row();
            }
        });

        next_section(ui, "Version");
        let update_text = match self.core.updater.state() {
            UpdateState::Checking => "checking for updates…".to_string(),
            UpdateState::UpToDate => "up to date".to_string(),
            UpdateState::Available { version, .. } => format!("{version} is available"),
            UpdateState::AvailableInScoop { version } => format!("get {version} with \"scoop update hzfx\""),
            UpdateState::Downloading => "downloading…".to_string(),
            UpdateState::Installed => "restarting…".to_string(),
            UpdateState::Unavailable(e) => format!("updates unavailable: {e}"),
            UpdateState::Failed(e) => format!("update failed: {e}"),
        };
        note(ui, &format!("{} · {update_text}", updater::VERSION));
        if let Some(previous) = self.core.updater.previous().map(str::to_owned)
            && pill_button(ui, "Go back to the previous version", 250.0, false).on_hover_text(previous).clicked()
        {
            self.core.updater.go_back();
        }
        if pill_button(ui, "Quit HzFX", 150.0, false).clicked() {
            self.core.quit = true;
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }
}

/// Paints the first `sung` characters in `color` on top of the line, row by row
/// (the line can wrap onto several rows).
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
            // Position in the row, interpolated within the glyph.
            let k = remaining.floor() as usize;
            let g = &glyphs[k];
            row_rect.left() + g.pos.x + g.advance_width * remaining.fract()
        };
        let clip = Rect::from_min_max(row_rect.min - Vec2::new(2.0, 2.0), Pos2::new(x, row_rect.bottom() + 2.0));
        p.with_clip_rect(clip.intersect(p.clip_rect())).galley(pos, galley.clone(), color);
        remaining -= n;
    }
}

/// Hour from 0 to 23, displayed as "23:00".
fn hour_value(h: &mut u8) -> egui::DragValue<'_> {
    egui::DragValue::new(h).range(0..=23).speed(0.1).custom_formatter(|v, _| format!("{:02}:00", v as u8))
}
