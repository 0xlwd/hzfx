# HzFX

**FM, AM and vintage radio sound for Spotify and other music apps.** A small Windows and Mac app, written in Rust. Formerly Radio FX.

<p align="center"><img src="docs/screenshot.png" width="620" alt="HzFX window: current song on a vinyl, spectrum, preset tiles, tone and dynamics knobs, gain reduction and volume"></p>

Spotify doesn't give access to its audio stream. So HzFX processes the sound **after** Spotify. On Windows it captures Spotify's sound directly; on Mac, Spotify plays into a virtual audio cable that HzFX reads.

```
Windows:  Spotify ──► HzFX (direct capture) ──► Headphones / speakers
Mac:      Spotify ──► BlackHole ──► HzFX ──► Headphones / speakers
```

## Install on Windows

1. Download [HzFX.exe](https://github.com/0xlwd/hzfx/releases/latest/download/HzFX.exe) and run it. Nothing else to install (Windows 10 version 2004 or newer). The exe isn't signed, so Windows may show a warning: click **More info > Run anyway**.
2. Play a song in Spotify. The input in **Settings** is **Spotify (direct)**.

Or with [Scoop](https://scoop.sh):

```sh
scoop bucket add hzfx https://github.com/0xlwd/hzfx
scoop install hzfx
```

Other music apps work too: Deezer, Apple Music, iTunes, TIDAL, Amazon Music, Qobuz, YouTube Music (desktop app), Media Player, foobar2000, MusicBee, AIMP, Winamp and VLC. They show up in **Settings > Input** while they run (**Refresh the list** if needed). Only the chosen app goes through HzFX; everything else on the PC plays as usual. The title and artwork also come from that app only: a video in the browser shows **Nothing playing**. Some apps (Spotify) have an unreadable media ID, so HzFX recognizes it the first time the app plays while it's the only player.

**How the direct capture works** (with Spotify as the example). Windows can capture one app's sound, but only *after* its volume in the mixer, and Spotify keeps playing in your headphones too. So HzFX lowers Spotify by 60 dB through its per-channel levels in the volume mixer (inaudible under the radio sound) and raises the capture by the same amount. Spotify's own volume slider changes its main volume, which HzFX leaves alone, so it keeps working. If the capture ever arrives louder than expected, the compensation turns off within one audio block. Spotify's levels come back when Spotify closes, when you quit HzFX or switch to a cable, and at the next launch after a crash. If HzFX quits while Spotify is closed, a small hidden helper waits for Spotify to restore them.

**With a virtual cable instead (optional).** Install [VB-CABLE](https://vb-audio.com/Cable/), set Spotify's output to **CABLE Input** in **Windows Settings > System > Sound > Volume mixer**, then pick **CABLE Output** as the input in HzFX. The cable and the output can run at different sample rates: HzFX converts between them.

## Install on Mac

1. Install **BlackHole 2ch** (free): `brew install blackhole-2ch`, or from [existential.audio/blackhole](https://existential.audio/blackhole/).
2. In **System Settings > Sound > Output**, pick **BlackHole 2ch**. macOS can't route a single app, so all the Mac's sound goes through HzFX.
3. Download [HzFX-macos.zip](https://github.com/0xlwd/hzfx/releases/latest/download/HzFX-macos.zip), unzip it and drag **HzFX** to Applications.
4. The app isn't signed with an Apple developer account. On first launch, **right-click > Open**, or run `xattr -dr com.apple.quarantine "/Applications/HzFX.app"`.
5. Allow **microphone** access (that's what macOS calls reading from BlackHole) and control of **Spotify** (for the current song).
6. In the app's **Settings** tab, check that the output is your headphones or speakers.

Mac limits: the volume keys don't control BlackHole (set the volume in Spotify or on your headphones). There's no system tray, launch at startup, auto-update or auto loudness.

## Download

Every version is in [Releases](https://github.com/0xlwd/hzfx/releases), and what changed is in the [changelog](CHANGELOG.md). GitHub Actions builds and tests every push to `main`; a release goes out when the version in `Cargo.toml` changes.

To build it yourself:

```sh
cargo build --release
# → target/release/hzfx.exe
```

## The processing

| Step | What it does |
|---|---|
| 30 Hz high-pass | Removes sub-bass that would make the compression pump |
| EQ | Low shelf (110 Hz), low-mid dip (350 Hz), high shelf (6 kHz) |
| Auto volume (AGC) | Slowly brings every song to the same level, measured like the ear hears it (K-weighting). With direct capture, the level of each song is remembered, so the next play starts right (kept on your PC, as fingerprints, not titles) |
| Drive | Pushes the signal into the compression |
| Punch | Adds bass harmonics, so you hear the bass even on small headphones |
| Air | Exciter: adds harmonics in the highs |
| 5-band compression | Splits at 120 Hz, 400 Hz, 2 kHz and 6 kHz, and compresses each band on its own |
| Stereo width | Mid/side processing. Everything below 120 Hz goes mono |
| Auto loudness | Optional (Windows). Adds bass and treble when the volume is low |
| Soft clipper | Rounds off the remaining peaks, at twice the sample rate to avoid artifacts |
| Look-ahead limiter | Sees peaks 2 ms ahead. Ceiling at −0.3 dBFS |
| Volume | Lowers the processed sound, to compare with the original at the same level |

In the side panel:

| Step | What it does |
|---|---|
| Custom EQ | 6 bands you drag with the mouse, right after the fixed EQ |
| Headphone correction | Imports an Equalizer APO config (Preamp, Filter, GraphicEQ, Include). Filters are reproduced exactly. A GraphicEQ curve is matched with 63 bell filters fitted over the whole curve (usually within 0.2 dB on average). Applied last, on both the original and the radio sound |

The loudness of what you hear is shown in **LUFS** (the unit streaming platforms use).

Four presets: **Soft**, **Pop FM**, **Urban** and **Night** (maximum compression, so you hear everything at low volume, without peaks). On each tile, the taller and more even the bars, the more compressed the sound. Turning a knob switches to **Custom**, the last tile: your own settings stay there, so you can try a preset and come back to them. **Switch to the Night preset at night** (in Settings) switches to Night between two hours, then back to your preset in the morning.

The selector above the song turns the radio sound **Off** (you hear the original) or picks one of three stations:

| Station | Sound |
|---|---|
| **FM** | Full band, stereo |
| **AM** | Mono, 120 Hz to 4.5 kHz |
| **Vintage** | Mono, 300 Hz to 3 kHz, mids forward, like a small tube radio |

**Crossfeed** (in the Phones tab): each ear also gets some of the other channel, like with speakers. Four levels:

- **Off**: plain headphone stereo.
- **Light**: subtle (bs2b, 650 Hz / 9.5 dB).
- **Natural**: the classic setting (bs2b, 700 Hz / 4.5 dB). Less tiring on long sessions and on old, very wide mixes.
- **Speakers**: more of the other channel, the small delay between the ears (0.26 ms) and a few faint room echoes, so the sound moves out of your head.

It's saved per output, so it can stay on for headphones and off for speakers.

**Auto loudness** (Windows, in Settings): at low volume, your ears lose bass and treble. HzFX reads the Windows volume and the music app's own slider, and brings them back, more as the volume goes down (up to +9 dB of bass and +4 dB of treble).

Drag the knobs up and down. Hover over one to see what it does. **Shift** gives fine control, and a **double-click** goes back to the preset value.

## Daily use

- The **sliders** button in the header widens the window and opens a tabbed panel: **EQ**, **Phones**, **Presets** (your own presets), **Lyrics** (synced, from [LRCLIB](https://lrclib.net)) and **Settings**.
- Drop an Equalizer APO config file on the window to import it as headphone correction. Then turn off Equalizer APO for those headphones, or the correction is applied twice.
- The button in the corner of the spectrum opens the **fullscreen visualizer** (Esc to exit).
- The **progress bar** under the title lets you seek in the song (click or drag).
- The artwork is the label of a **spinning vinyl**, which slows down and stops on pause.
- The window background slowly takes the **colors of the artwork**.
- Shortcuts in the window: **Space** plays or pauses, **←** and **→** change song, **O** turns the radio sound on or off.
- **Lyrics** scroll karaoke-style: the current line fills with color as it's sung (word by word when LRCLIB has that detail).
- HzFX **follows the system default output** (headphones → speakers) and keeps **separate settings per output**: preset, EQ and headphone correction. Both can be turned off in **Settings**.
- If a device is unplugged, HzFX **reconnects on its own** when it comes back.
- The **current song** (title, artist, artwork) shows with previous / play / next buttons. This comes from the Windows media API, so there's no need for the Spotify API. The spectrum glow takes the artwork's color.
- **Compact mode** (the button next to minimize) turns the window into a small always-on-top bar with the artwork, playback buttons, progress and spectrum. Double-click it to go back to the full window.
- Pick the **accent color** in **Settings**: ten plain colors and nine gradients, including **Frost** and **Chrome**.
- **Closing the window** keeps HzFX running in the **system tray**: the window and its rendering are freed, and only the audio engine stays in memory. Click the icon to reopen it, right-click to turn the radio sound on or off, or to quit.
- Hovering the taskbar icon shows **previous / play / next** buttons under the window preview (Windows).
- Turn on **Launch with Windows** in **Settings**. The app then starts straight in the system tray. If you rename or move the exe, open it once and Windows will find it again.
- Settings are saved in `%APPDATA%\HzFX` (`~/.config/hzfx` on Mac). See [Files on your computer](#files-on-your-computer).
- Running the exe while it's already running just reopens the window.
- **Updates**: at startup and every 6 hours, the app looks for a newer release and shows an **Update** button. The version you had before is kept (about 9 MB in the settings folder), so you can go back to it from **Settings > Version**. If you installed HzFX with Scoop, update it with `scoop update hzfx`.

## Files on your computer

Everything is in `%APPDATA%\HzFX` (`~/.config/hzfx` on Mac). The folder was called `RadioFX` before the app changed its name; it's renamed at the first launch.

| File | What it's for |
|---|---|
| `config.ini` | Your settings and presets |
| `track_levels.txt` | Level of each song, for the auto volume (fingerprints, not titles) |
| `media_ids.txt`, `media_player.txt` | Which media player belongs to which music app, and the last one followed |
| `app_volumes.txt` | Volume to give back to the music app (direct capture) |
| `previous.exe`, `previous.txt` | The version you had before the last update |
| `hzfx.log` | Diagnostic log, without song titles |

To remove HzFX, turn off **Launch with Windows**, quit the app, then delete the exe (or run `scoop uninstall hzfx`) and this folder.

## Known limits

- **No speed-up**: the sound arrives in real time, so it can't play faster than it arrives.
- About **35 ms of latency**, which doesn't matter for music.
- With the window open, OpenGL rendering uses about 50 MB of RAM.

## Structure

```
src/
├── main.rs        Main loop: window ↔ system tray
├── state.rs       State that outlives the window (engine, settings, devices)
├── ui/            Hand-drawn egui interface, animations
│   ├── mod.rs         Window, main column, compact mode, fonts
│   ├── presets.rs     Preset tiles
│   ├── selector.rs    Station selector (tuner scale)
│   ├── fields.rs      Lists, text field, values and slider of the side panel
│   ├── panel.rs       Tabbed side panel
│   ├── eq_graph.rs    Frequency graph and EQ points
│   └── visualizer.rs  Fullscreen visualizer
├── audio.rs       Capture and playback (cpal / WASAPI), ring buffer, clock drift
├── direct.rs      Direct capture of a music app on Windows (process loopback)
├── crashlog.rs    Diagnostic log (hzfx.log in the settings folder)
├── platform.rs    System tray, launch at startup, system volume (Windows)
├── config.rs      Saves the settings
├── params.rs      Settings, presets, lock-free shared meters (atomics)
├── media.rs       Current song and controls (Windows media API, AppleScript on Mac)
├── lyrics.rs      Synced lyrics (LRCLIB)
├── apo.rs         Equalizer APO config import
├── tracks.rs      Remembered level of each song
├── updater.rs     Updates from the GitHub release
├── icon.rs        App icon and playback glyphs drawn by code
└── dsp/
    ├── mod.rs         Radio chain + spectrum analyzer
    ├── biquad.rs      Filters (RBJ cookbook)
    ├── dynamics.rs    AGC, compressor, clipper, limiter
    ├── filters.rs     Filter banks (EQ, headphones), LUFS meter
    ├── character.rs   Stations (FM, AM, vintage) and crossfeed
    └── resampler.rs   Variable-ratio resampler (windowed sinc)
build.rs           Exe icon and metadata, build commit
assets/            Icons (regenerate with `cargo test export_icon -- --ignored`) and fonts
bucket/            Scoop manifest, updated by the CI at each release
packaging/         Mac app (Info.plist, build script) and release notes
```

The only `unsafe` blocks are system calls in `platform.rs` (single instance, tray message loop, system volume, taskbar buttons, local time), `direct.rs` (process loopback capture, Spotify's mixer levels), `crashlog.rs` (crash filter) and `media.rs` (WinRT setup), each with a comment.

A diagnostic log, `hzfx.log`, sits next to the settings: direct capture steps, the followed media player, panics and native crashes.

`HZFX_DEMO=1` animates the meters without audio, which helps when working on the interface.

## License

MIT, see [LICENSE](LICENSE).

Fonts: [Space Grotesk](https://github.com/floriankarsten/space-grotesk), [JetBrains Mono](https://github.com/JetBrains/JetBrainsMono) and [Oxanium](https://github.com/sevmeyer/oxanium), all under the SIL Open Font License (`assets/fonts/`).
