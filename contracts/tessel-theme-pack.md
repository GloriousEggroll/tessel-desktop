# Tessel theme packs (`.tessel-theme`)

A theme pack is the look of a Tessel desktop in one file: style, icons,
pointer, fonts, dock and panel layout, and wallpapers. Settings → Desktop
Layout → **Theme packs** saves the current look, applies a saved pack, exports
one to share, and imports one made by someone else.

Code: `components/settings/desktop/src/theme_share.rs` (format, checks,
library, apply) and the section in `layout.rs`.

## Where packs live

| What | Path |
|---|---|
| Saved packs | `$XDG_DATA_HOME/tessel/themes/<stem>.tessel-theme` (`~/.local/share/tessel/themes/`) |
| Wallpaper files of an applied pack | `$XDG_DATA_HOME/tessel/themes/<stem>/<key>-<name>` |
| Automatic backups | saved packs with `"backup": true`, named "Before <pack>" |

`<stem>` is made from the pack name: lowercase ASCII letters, digits and
dashes, at most 48 characters, `theme` when nothing is left (`Night Owl` →
`night-owl`). A different pack whose name gives the same stem gets `-2`, `-3`, …;
saving a pack under an existing name replaces it. Folders are created with
mode 0700, files 0600, written to a temporary file and renamed into place
(never through a link).

## File format

One UTF-8 JSON object, at most 96 MiB. Every key outside the lists below is
refused; there are no extension keys.

```json
{
  "format": "tessel-theme-pack",
  "version": 1,
  "name": "Night Owl",
  "author": "Someone",
  "description": "Dark and calm.\nMade for a 4K screen.",
  "appearance": {
    "color_scheme": "prefer-dark",
    "icon_theme": "Papirus-Dark",
    "cursor_theme": "Bibata-Modern-Classic",
    "cursor_size": 32,
    "fonts": {
      "interface": "Cantarell 11",
      "document": "Cantarell 11",
      "monospace": "Source Code Pro 10",
      "titlebar": "Cantarell Bold 11"
    }
  },
  "layout": {
    "dock": { "mode": "bar", "edge": "bottom", "accent_color": "#3584e4", "...": "..." },
    "workspaces": 4,
    "gapless": false,
    "clock": { "stacked": true, "use_24_hour": false },
    "desktop_icons": true
  },
  "wallpapers": [
    { "monitor": "DP-1", "mode": "Fill", "color": "rgb(0,0,0)", "media": "m1" },
    { "monitor": "HDMI-A-1", "mode": "Color Only", "color": "rgb(18,52,86)" }
  ],
  "media": {
    "m1": { "name": "sunset.jpg", "data": "<base64>" }
  }
}
```

| Key | Required | Rule |
|---|---|---|
| `format` | yes | exactly `tessel-theme-pack` |
| `version` | yes | integer `1`. A larger number is refused with "needs a newer version of Tessel". |
| `name` | yes | 1–64 characters after trimming, no control or bidi/zero-width characters |
| `author` | no | at most 100 characters, same character rule |
| `description` | no | at most 1000 characters, newlines allowed |
| `backup` | no | boolean; set only on the automatic "Before …" packs. Cleared on import. |
| `appearance` | no | see below; a missing key leaves that setting alone |
| `layout` | no | a Desktop Layout preset body, see below |
| `wallpapers` | no | at most 16 entries, see below |
| `media` | no | at most 8 files, 64 MiB together (decoded), each used by a wallpaper |

### `appearance`

| Key | Rule | Written like the Theme & Wallpaper page |
|---|---|---|
| `color_scheme` | `default`, `prefer-light` or `prefer-dark` | gsettings `org.gnome.desktop.interface color-scheme` |
| `icon_theme` | theme directory name (no `/`, no leading `.`, ≤128 chars) | `IconThemeSettings::set` (gsettings, GTK settings.ini, Tessel's choice file) |
| `cursor_theme` | same rule | `CursorThemeSettings::set` (gsettings, settings.ini, tessel-wc environment, `default` index) |
| `cursor_size` | one of 24, 32, 48, 64, 96 | `CursorThemeSettings::set_size` (the Accessibility backend) |
| `fonts` | keys `interface`, `document`, `monospace`, `titlebar`; Pango font descriptions with a family, ≤200 chars | `FontSettings::set` (gsettings, settings.ini, rc.xml window title font) |

Themes and fonts that are not installed are listed as warnings before
anything is applied, and are skipped (the current one stays). Nothing is
ever installed.

### `layout`

Keys `dock`, `workspaces`, `gapless`, `clock`, `desktop_icons`: the body of a
Desktop Layout preset (`layout_presets::parse_preset`), checked with the same
code, so the dock's own `DockConfig` validation applies. `dock` may contain
only the dock settings API fields (`settings_api::settings_fields()`), minus the
machine-specific `monitor` and `monitor_overrides` (only the automatic "Before …"
backups, `"backup": true`, may keep them, so Undo restores each display's own
placement; export and import drop them). A shared pack's `edge` and
`alignment` are the placement the dock shows (its chosen display, else the
first connected one), not the global value per-display placement overrides.
`pins` (pinned apps) is not a settings field and is refused. `workspaces` is
1–100. Applying goes through `layout_presets::apply_preset`, as the Desktop
Layout page does; a pack that sets `edge` or `alignment` resets
`monitor_overrides`, so it applies on every display.

### `wallpapers` and `media`

| Key | Rule |
|---|---|
| `monitor` | connector name: 1–64 of `A–Z a–z 0–9 - _ .`, not starting with `.`; once per pack |
| `mode` | `Fill`, `Fit`, `Stretch`, `Center`, `Tile` or `Color Only` |
| `color` | a colour GDK can parse, ≤64 printable ASCII characters; stored as `rgb(…)` |
| `media` | a key of `media`. Required unless `mode` is `Color Only`, and not allowed with it. |

`media` keys are 1–32 of `a–z 0–9 _ -`. Each file has:

- `name`: 1–96 of `A–Z a–z 0–9 space . _ - ( ) +`, not starting with `.` or
  a space, no `..`, no `/` or `\`, and an extension Tessel Shell shows as a
  wallpaper: png, jpg, jpeg, webp, bmp, gif, mp4, m4v, mov, webm.
- `data`: standard base64 with padding (strict).

The decoded bytes must start with the signature of the format the extension
names (PNG, JPEG, GIF, WebP `RIFF…WEBP`, BMP `BM`, ISO media `ftyp` for
mp4/m4v/mov, WebM/Matroska `1A 45 DF A3`). Any other file is refused.

On apply, the files are written to the pack's own folder as
`<key>-<name>` (spaces become `_`). Each connected display gets the
entry with its connector name, or the pack's first entry. The wallpaper is set
through Tessel Shell's socket (`{"cmd": "set", …}`); when the shell is not
running, it is saved in `wallpapers.json` for its next start.

## What a pack never contains

- Pinned apps, dock launchers or anything with an `Exec` line.
- Keyboard shortcuts, custom commands, startup apps, `CALLBACK_CMD`, environment
  variables.
- Free-form compositor configuration (rc.xml XML). The window title font
  goes through the Fonts backend, which writes only that element.
- Display names in the dock (`monitor`, `monitor_overrides`), display
  arrangement, scaling, refresh rates.
- The lock and login screens: the lock screen has personal options (name,
  slideshow folders), and the login screen needs administrator rights.
- Passwords, accounts, network settings or any file other than wallpaper
  pictures and videos.

## Import, apply and undo

1. **Import…** reads at most 96 MiB from a regular file (FIFOs and devices are
   refused) and checks it. If anything is refused, nothing is written and
   the reason is shown.
2. A dialog lists what the pack changes and warns about missing themes and
   fonts. **Save to Theme Packs** stores it and **Save and Apply** also
   applies it. The stored file is written again from the checked values,
   not copied.
3. Before a pack is applied, the current look (wallpaper files included) is
   saved as "Before <pack>". If that fails, nothing is changed. The toast's
   **Undo** applies that backup. Applying a backup makes no new backup.
4. Layout and wallpapers are applied first (worker thread), then style, icons,
   fonts and pointer (GTK thread). Failures are listed; the parts that
   worked stay applied.

**Export…** loads the saved pack, checks it again and writes it to the chosen
place with the `.tessel-theme` extension. **Delete** removes the file, and the
pack's wallpaper folder too unless a display still uses one of its files.
