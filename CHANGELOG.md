# Changelog

## 1.3.6 (2026-12-25)

- The Off / FM / AM / Vintage selector now looks like the scale of a radio tuner: a lit needle slides to the station, and the light goes out on Off. Compact mode has it too.

## 1.3.5 (2026-12-25)

- Fixed: with a video playing in the browser, HzFX could show the video instead of the Spotify song, or "Nothing playing" in the middle of a song.

## 1.3.4 (2026-12-23)

- The spectrum no longer depends on the volume: the bars stay high when you listen quietly, and rise more in quiet music. The L and R meters still show the real output level.

## 1.3.3 (2026-12-23)

- Spectrum: more precise, a note no longer raises the bars around it. Bars rise smoothly and fall faster and faster, and their marks wait at the top.
- The spectrum is no longer computed when the window is closed or minimized.

## 1.3.2 (2026-12-23)

- The song has more room: larger title, on two rows if needed, and a progress bar over the full width. Loudness and output levels are now next to the spectrum.
- Side panel: sections are easier to tell apart.
- Fewer text sizes, and the same digits everywhere.

## 1.3.1 (2026-12-23)

- Side panel: lists, text field, values and the auto volume slider now match the rest of the app.

## 1.3.0 (2026-12-23)

- One selector instead of three controls: **Off**, **FM**, **AM** or **Vintage**. It replaces the power button and the Original / Radio switch, and picking a preset turns the sound on.
- Removed: Match volume.
- If the sound can't start, HzFX tries again on its own, less and less often.

## 1.2.2 (2026-12-23)

- New icon: a record whose grooves rise and fade away. In the taskbar and the system tray, it takes the accent color.
- The play and power buttons are flat again.
- Blood red is the default color. Yours does not change if you already use HzFX.

## 1.2.1 (2026-12-22)

- The play and power buttons and the volume handle have some depth too, to go with the knobs.
- Fixed: the glow of the power button was cut into a square.

## 1.2.0 (2026-12-22)

- New knobs, with depth: brushed metal, a notched rim, and a ring of light set into the same collar.

## 1.1.0 (2026-12-22)

- **Nine gradients** in **Settings > Appearance**, next to the plain colors: Crimson, Sunset, Citrus, Ocean, Frost, Ice, Aurora, Neon and Chrome. They color the spectrum, buttons, knobs, volume and meters.
- **Frost** and **Chrome** have their own look: ice over deep water, and polished metal.

## 1.0.2 (2026-12-22)

- Fixed: the app didn't notice that Scoop had installed it, so its own **Update** button could get in the way.

## 1.0.1 (2026-12-22)

- HzFX can be installed with [Scoop](https://scoop.sh). In that case, updates go through Scoop: the app tells you when there is one.

## 1.0.0 (2026-12-22)

First numbered version. The app was called Radio FX before.

- **Radio sound** for Spotify and other music apps: compression, EQ, bass and treble harmonics, limiter.
- **Direct capture** on Windows: no virtual cable to install. Only the chosen music app is processed.
- **Four presets** (Soft, Pop FM, Urban, Night), your own presets, and three stations: FM, AM and Vintage.
- **Auto volume** that remembers the level of each song.
- **Headphones**: crossfeed, and import of Equalizer APO corrections.
- **Custom EQ**, and separate settings for each output.
- **Current song** on a spinning vinyl, synced lyrics, fullscreen visualizer and compact mode.
- **Updates** from the app, with a way back to the previous version.

On Mac, the app needs BlackHole and has no auto-update: see the [README](https://github.com/0xlwd/hzfx#install-on-mac).
