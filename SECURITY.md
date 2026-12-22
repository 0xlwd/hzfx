# Security

## Supported versions

Only the [latest release](https://github.com/0xlwd/radio-fx/releases/tag/latest) gets fixes.

## Report a vulnerability

Please don't open a public issue. Use the private form instead: [report a vulnerability](https://github.com/0xlwd/radio-fx/security/advisories/new).

Describe what an attacker could do and how to reproduce it. If you attach `radio-fx.log`, note that it contains the titles of songs you played recently.

This is a side project maintained by one person, so there is no guaranteed response time.

## What the app does online

| Service | When | What is sent |
|---|---|---|
| GitHub | At startup and every 6 hours (Windows only) | A request for the latest release |
| [LRCLIB](https://lrclib.net) | At each new song | The title and artist, to find the lyrics |

There is no account, analytics or telemetry. The captured sound is processed in memory: it is never recorded or sent. Settings, logs and the remembered level of each song stay on your computer, in `%APPDATA%\RadioFX` on Windows.

## Known limits

- **The Windows app isn't signed.** Windows shows a warning the first time you run it.
- **Updates rely on HTTPS and GitHub.** An update is downloaded only when you click **Update**, and the app doesn't check a separate signature.
- **The Mac app isn't notarized by Apple.** The README explains how to open it.
