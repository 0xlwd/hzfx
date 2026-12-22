# Security

## Supported versions

Only the [latest release](https://github.com/0xlwd/radio-fx/releases/tag/latest) gets fixes.

## Report a vulnerability

Please don't open a public issue. Use the private form instead: [report a vulnerability](https://github.com/0xlwd/radio-fx/security/advisories/new).

Describe what an attacker could do and how to reproduce it. You can attach `radio-fx.log`: it doesn't contain song titles.

This is a side project maintained by one person, so there is no guaranteed response time.

## What the app does online

| Service | When | What is sent |
|---|---|---|
| GitHub | At startup and every 6 hours (Windows only) | A request for the latest release |
| [LRCLIB](https://lrclib.net) | When lyrics are on screen (Lyrics tab or fullscreen visualizer) | The song's title and artist |

There is no account, analytics or telemetry. The captured sound is processed in memory: it is never recorded or sent. Settings, logs and the remembered level of each song stay on your computer, in `%APPDATA%\RadioFX` on Windows.

## Known limits

- **The Windows app isn't signed.** Windows shows a warning the first time you run it.
- **Updates rely on HTTPS and GitHub.** An update is downloaded only when you click **Update**, and the app doesn't check a separate signature.
- **The Mac app isn't notarized by Apple.** The README explains how to open it.
