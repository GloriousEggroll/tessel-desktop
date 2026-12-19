# Global shortcuts of applications (GlobalShortcuts portal)

An application asks `org.freedesktop.portal.GlobalShortcuts` for keys that work while another window
has the focus (push to talk). Three parts work together:

| Part | Does |
|---|---|
| `tessel-wc` (`components/wc/src/global-shortcuts.c`) | `tessel-global-shortcuts-v1`: watches for a key, reports press and release |
| `xdg-desktop-portal-tessel` (`components/portal/src/global_shortcuts/`) | the portal backend; reads the store, never writes it |
| `tessel-global-shortcuts` (package `tessel-settings`) | the approval window; it and Global Settings > Keyboard Shortcuts are the only writers of the store |

## Store

`$XDG_CONFIG_HOME/tessel/global-shortcuts` (`~/.config/tessel/global-shortcuts`), UTF-8, mode 0600, replaced
atomically (temporary file in the same directory, then rename). The portal watches the directory.

The first line is `# tessel-global-shortcuts 1`. Empty lines and lines starting with `#` are skipped. Every
other line is one shortcut, six fields separated by one TAB:

    app_id  shortcut_id  trigger  pass  suggested  description

- In every field `\` is written `\\`, TAB `\t`, newline `\n` and carriage return `\r`.
- `trigger`: the key in use; empty: the user turned this shortcut off. Off is an answer, the application is not
  asked about again.
- `pass`: `1` the focused window also gets the key, `0` it does not.
- `suggested`: what the application suggested when the user last answered, verbatim (may be empty or invalid).
- A line with another number of fields, an empty `app_id` or an empty `shortcut_id` is ignored by readers. The last
  line wins when `(app_id, shortcut_id)` appears twice.

## Triggers

The XDG shortcuts specification: modifiers `CTRL`, `ALT`, `SHIFT`, `NUM`, `LOGO` (any letter case), then one
xkbcommon keysym name, joined with `+`: `CTRL+ALT+v`, `F9`, `Control_R`, `SHIFT+LOGO+Page_Up`. Writers write the
modifiers in the order CTRL, ALT, SHIFT, LOGO and letters in lower case. `NUM` is accepted and ignored.
A modifier key alone (`Control_R`, `Alt_L`, `Shift_L`) is a valid key. A single key is valid.

## Does the focused window also get the key?

Default of `pass` for a new key: `1` without CTRL, ALT or LOGO (a plain key taken from every window could not be
typed any more, and push to talk must not stop the key from working in the game), `0` with one of them. The user can
change it. For a modifier key alone it is always `1`.

With `pass` 1 further held modifiers do not matter (push to talk on V also works while running with Shift); with 0
the modifiers must be exactly those of the trigger. Tessel's own shortcuts win over application shortcuts.

## Approval window

    tessel-global-shortcuts --approve APP_ID

Standard input: one line per shortcut the application asks for, `shortcut_id TAB suggested TAB description`,
escaped as above, until end of file. The portal runs it only when a shortcut is not in the store or its `suggested`
differs from the stored one. Shortcuts already in the store show their current key, except that a changed suggestion
replaces it in the window (one that is empty or not a key does not: the user's key stays).

Exit status: `0` the answer is in the store (also when the user chose "Don't Allow": then shortcuts
that are new are stored with an empty trigger, the others keep their key, and the new suggestion is noted); `1` closed without an answer, nothing stored, the application may ask again;
`2` error. SIGTERM closes the window with status 1. Nothing is printed on standard output.

`tessel-settings --section shortcuts` is what the portal opens for `ConfigureShortcuts`.
