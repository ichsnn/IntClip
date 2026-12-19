# IntClip Design System

This document captures IntClip's shared dark-first design system, visual tokens, layout rules, and UX patterns across the Tauri desktop app (`crates/intclip-desktop/frontend/`) and the browser extension (`extension/`).

## 1. Design Principles

- **Shared dark-first palette**: Desktop and extension share the same deep navy-slate background (`#0e1015`), elevated panels, and blue-to-cyan gradient (`--grad`) so both surfaces feel like one product.
- **Real-time, engine-authoritative state**: Download status, speed, progress, and diagnostics (`FFmpeg`, `yt-dlp`, proxy, storage mode) come directly from `intclip-engine` via SSE (`GET /events`) and `/health`.
- **Progressive disclosure**: Secondary details stay out of the way until needed (e.g., the desktop Details panel collapses until a download is selected; the extension hides unused quality selectors when `yt-dlp` is missing).
- **Compact & task-focused chrome**: Headers and toolbars favor tight vertical rhythm, clear action grouping, and full-width inline banners over cramped multi-line notices.
- **Non-destructive defaults**: Removing history entries keeps downloaded MP4 files on disk unless the user explicitly checks the delete-file option.

## 2. Color Palette & Design Tokens

Tokens are defined as CSS custom properties in `:root` inside `crates/intclip-desktop/frontend/styles.css` and `extension/popup.css`:

| Role | Token | Desktop | Extension | Notes |
| --- | --- | --- | --- | --- |
| App background | `--bg` | `#0e1015` | `#0e1015` | Base canvas |
| Primary panel | `--panel` | `#141722` | `#151823` | Cards, headers, dialogs |
| Elevated surface | `--panel-2` | `#1b1f2c` | `#1b1f2c` | Buttons, inputs, pills |
| Highest surface | `--panel-3` | `#232939` | `#232939` | Hover fills, scrollbars |
| Hairline border | `--line` | `#23293a` | `#272e3f` | Default dividers & outlines |
| Strong border | `--line-hi` | `#384155` | `#3a4356` | Hover & dialog borders |
| Primary text | `--text` | `#edf0f5` | `#edf0f5` | Titles, body copy |
| Secondary text | `--dim` / `--text-dim` | `#98a1b3` | `#98a1b3` | Metadata, descriptions |
| Muted text | `--faint` / `--text-faint` | `#6c7589` | `#6b7385` | Labels, placeholders, timestamps |
| Accent | `--accent` | `#38bdf8` | `#38bdf8` | Active nav, focus borders, links |
| Accent secondary | `--accent-2` | `#22d3ee` | `#22d3ee` | Gradient endpoint |
| Ink on accent | `--ink` | `#03222e` | `#03222e` | Text on primary gradient buttons |
| Success | `--ok` | `#34d399` | `#34d399` | Connected, Completed, Available |
| Warning | `--warn` | `#fbbf24` | `#fbbf24` (inline) | Missing tools, `yt-dlp` notice |
| Error / danger | `--err` | `#f87171` | `#f87171` | Failed, Cancel, Delete, Offline |
| Primary gradient | `--grad` | `linear-gradient(135deg, #3b82f6 0%, #22d3ee 100%)` | Same | Primary CTAs, progress fills, logo |
| Focus ring | `--ring` | `0 0 0 3px rgba(56, 189, 248, .22)` | Same | Keyboard & input focus |

## 3. Typography, Clamping & Motion

- **UI font stack**: `system-ui, -apple-system, "Segoe UI", Roboto, sans-serif`, base `13px / 1.45`, `-webkit-font-smoothing: antialiased`.
- **Monospace stack**: `ui-monospace, SFMono-Regular, Consolas, monospace` for paths, data folders, env vars (`HLS_PROXY_URL`, `FFMPEG_PATH`), and CLI hints.
- **Numeric alignment**: Use `font-variant-numeric: tabular-nums` for speeds, percentages, sizes, and timers so live SSE updates do not jitter horizontally.
- **Long title clamping**: Video titles use `-webkit-line-clamp: 2` (`display: -webkit-box; -webkit-box-orient: vertical; overflow: hidden;`) with `title` attribute tooltip for the full name.
- **Border radii**: Cards/dialogs `12–14px`, inputs/buttons/nav items `8px`, thumbnails `7–8px`, status pills/extension CTAs `99px` (full pill).
- **Motion**: Short transitions (`120–180ms`), `spin` for refresh icons/spinners, `pulse-dot` for active status dots, and diagonal striped animation on active extension progress bars.

## 4. Desktop Application UI (`crates/intclip-desktop/frontend/`)

### Layout Shell
- Two-pane layout: `.main-shell` (toolbar + view + status bar) and a full-height (`100vh`) collapsible right-side `#details` panel (`--details-w: clamp(300px, 31vw, 350px)`).
- On narrower windows (`<= 880px`), `#details` switches to an overlay drawer with a soft shadow.
- `#details` stays hidden and `inert` until a download row is selected.

### Toolbar Grouping
Top toolbar (`--header-h: 56px`) separates primary creation, list querying, and app configuration:

```text
[ + Add ] | [ 🔍 Search… ] [ ▽ Status ▾ ] [ ⇅ Sort ▾ ] [ ↻ ]        [ ⚙ ]
```

- **Left**: Primary `+ Add` button, followed by a subtle vertical divider.
- **Center/Left**: Query group (`Search file names…`, status filter: `All`, `Completed`, `Uncompleted`, `Failed`, `Missing`, `Other`, sort order, and `Refresh` adjacent to the filters).
- **Far right**: Standalone `Settings` (`⚙`) icon button.

### Download List & Bulk Selection
- Columns: Checkbox (`24px`) · File name + metadata (`1fr`) · Status pill (`118px`) · Size (`80px`) · Actions (`96px`).
- Supports Select-All header checkbox, per-row checkboxes, and `Shift+Click` range selection, revealing the contextual bulk action bar.
- At `<= 760px`, the size column hides and the `+ Add` label collapses to an icon button.

### Full-Page Settings View (`#settings-view`)
- Replaces the downloads view rather than opening as a modal dialog.
- Header: `← Downloads` back button, divider, `Settings` title, and `Reset defaults`.
- Two-column `.settings-body`:
  - **Left sidebar (`212px`)** grouped by context:
    - *Preferences*: `Downloads`, `Network & Privacy`
    - *System*: `Engine & Tools`
  - **Right scrollable panel**:
    - *Downloads*: Default download folder (text input + `Browse…` native folder picker + `Open`), default workers, filter memory, and auto-open Details toggle.
    - *Network & Privacy*: Default route (`Direct` / `Proxy`), egress IP check, and `HLS_PROXY_URL` diagnostic status.
    - *Engine & Tools*: Engine version, storage mode (`Installed`, `Portable`, `Portable fallback`), active data folder path, portable read-only fallback notice, `FFmpeg` availability & setup hint, and `yt-dlp` status + Install/Update button with live progress/ETA bar.
- At `<= 760px`, the sidebar stacks horizontally above the content panel.

### Dialogs
- **Add download (`#add-dialog`)**: URL input + `Fetch` → preview thumbnail, title, quality selector, output name, route/workers, and `Download` CTA (supports `.m3u8` and web URLs via `yt-dlp`).
- **Delete (`#delete-dialog`)**: Confirms removing history entries (single or bulk) with an unchecked-by-default option to also delete MP4 files from disk.
- **Close confirmation (`#close-dialog`)**: Prompts when closing with active downloads (`Stay open` vs `Cancel downloads & quit`).
- **First-run `yt-dlp` onboarding (`#ytdlp-onboarding-dialog`)**: Shown once when `ytdlpAvailable === false` and not yet dismissed, featuring live progress/ETA and `Not now` / `Install yt-dlp` actions.

## 5. Browser Extension UI (`extension/`)

- **Popup dimensions**: Fixed `440px` width, `max-height: 600px`, single scrollable flow per view (`homeView`, `historyView`, `settingsView`).
- **Compact single-row header**: `24×24` gradient logo + `IntClip` (`13.5px`), inline status pill (`● Connected` / `● Connected · Proxy` / `● Offline` with full tooltip), and `26×26` refresh icon button (`border-bottom: 1px solid var(--line)`).
- **Stream cards (`.stream-card`)**: 3-column CSS grid (`auto minmax(0, 1fr) auto`) containing thumbnail (`128×72`), 2-line clamped title + host + quality selector, and pill `Download` button.
  - When a web video requires `yt-dlp` and `ytdlpAvailable === false`, the unused quality dropdown is hidden, `Download` is disabled, and an amber `.ytdlp-warning` banner spans full width (`grid-column: 1 / -1`) explaining: `Requires yt-dlp — Open IntClip Desktop → Settings (⚙) → Engine & Tools → Install.`
- **Active download cards**: Show job phase pill, animated striped progress bar, quality/percentage (segment count shown only when `totalSegments > 0`), speed, and locally ticked 1-second `Elapsed M:SS` counter.
- **History cards (`.history-card`)**: Omit the progress bar; use `.history-main` flex layout with an `88×50` cached FFmpeg thumbnail (`.history-thumb`, falling back to `▶`), quality/size/elapsed/date metadata, and pill actions: **Play**, **Open folder**, and **Remove**.

## 6. Accessibility & Security Constraints

- **Keyboard & focus**: All interactive controls provide visible `:focus-visible` outlines or `--ring` shadows; `Esc` closes dialogs, Settings, or the Details panel; non-open Details uses `inert` + `aria-hidden="true"`.
- **Labels & live regions**: Icon-only buttons require `aria-label` and `title`; status messages, toasts, and inline feedback use `role="status"` / `aria-live="polite"`.
- **Tauri CSP compliance**: Desktop frontend uses zero inline `<script>` or inline `style=""` attributes and keeps `connect-src ipc: http://ipc.localhost`.
- **Extension CSP compliance**: Extension uses external `popup.js`/`popup.css` and `img.crossOrigin = "anonymous"` for engine thumbnail requests so Chromium attaches the extension `Origin` header.
