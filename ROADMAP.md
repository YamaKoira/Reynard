# Reynard roadmap

Small releases. Done releases first (newest on top), then what's agreed, later ideas and dropped ones.

## 0.8.6 — Yile for Folder, a steady popup (done)
- Settings > General > Folder button: "Show it in Yile". With Yile installed, Folder runs `yile --tab <file>`: the Yile you have open gets a new tab with the file selected (no Yile open: a new window). Off by default (other people use Reynard too); greyed out without Yile. Yile is found through App Paths (its install.bat registers it), then `%ProgramFiles%\Yile`, then PATH; on Linux `yile` on PATH or `~/.local/bin/yile`. Saved as `use_yile` in settings.toml (only written once you change it). An older settings page that doesn't send it keeps what the file says.
- Popup: one fixed size (340 x 440) on every tab and while things load, so nothing moves under the pointer; the list scrolls inside; Clear Downloads and the Status buttons stay at the bottom; messages float over the bottom instead of pushing things down.
- Status: a Yile row (used for Folder / installed but off / not installed), and "(dev)" after the add-on's version for the dev copy.
- Niffler got the same popup layout, so the two look alike.

## Next (agreed)
- (nothing queued)

## Later (ideas)
- Chrome: the toolbar fox can take ~30 s to notice a download started elsewhere (the service worker sleeps). Fine for now.

## Dropped
- (none yet)
