//! `settings_search.py`: searchable setting metadata without importing or
//! starting page backends.
use std::collections::HashMap;
use std::sync::LazyLock;

use gs_base::Setting;
use unicode_normalization::{char::canonical_combining_class, UnicodeNormalization};

static WORDS: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"[\p{L}\p{N}]+").unwrap());

/// NFKD, casefold, drop combining marks, keep `[^\W_]+` tokens joined by spaces.
pub fn normalize(text: &str) -> String {
    let folded = tessel_core::pyjson::casefold(&text.nfkd().collect::<String>());
    let stripped: String = folded.chars().filter(|c| canonical_combining_class(*c) == 0).collect();
    WORDS.find_iter(&stripped).map(|m| m.as_str()).collect::<Vec<_>>().join(" ")
}

/// Titles/labels correspond to existing controls (178 entries in Python order plus the Rust-only Printers entries, then the Rust-only Archive Manager, Clipboard, Passwords and System Information pages).
pub static SETTINGS: &[Setting] = &[
    Setting { section: "login", key: "picture", title: "Login screen wallpaper", detail: "Choose the system login screen background.", keywords: "greeter login wallpaper image background", labels: &[], target: "picture", subpage: "" },
    Setting { section: "login", key: "blur_strength", title: "Login screen blur and transparency", detail: "Adjust the login screen appearance.", keywords: "greeter blur transparency", labels: &[], target: "blur_strength", subpage: "" },
    Setting { section: "login", key: "idle_seconds", title: "Login screen idle clock", detail: "Choose idle timing and 12 or 24-hour time.", keywords: "greeter idle clock time", labels: &[], target: "idle_seconds", subpage: "" },
    Setting { section: "login", key: "default_session", title: "Default login session", detail: "Choose an installed Wayland desktop session.", keywords: "greeter session tessel-wc desktop", labels: &[], target: "default_session", subpage: "" },
    Setting { section: "login", key: "login_displays", title: "Login screen displays", detail: "Use your display layout, rotation and primary display on the login screen.", keywords: "greeter login screen lock screen display displays monitor monitors screen primary main default rotate rotation rotated portrait sideways turned orientation layout arrangement", labels: &["Use My Display Layout", "Reset to Automatic"], target: "login_displays", subpage: "" },
    Setting { section: "login", key: "autologin", title: "Automatic sign-in", detail: "Sign in to a user account without a password when the computer starts.", keywords: "greeter login screen autologin auto login auto-login automatic automatically sign in signin log in logon without password passwordless skip password boot startup start up user account session greetd keyring unlock keyring automatically saved passwords locked", labels: &["Sign in automatically", "Keyring password"], target: "autologin", subpage: "" },
    Setting { section: "keyboard", key: "automatic", title: "Automatic on-screen keyboard", detail: "Show for touchscreens when no physical keyboard is connected.", keywords: "touch screen virtual keyboard typing automatic", labels: &[], target: "keyboard-automatic", subpage: "" },
    Setting { section: "keyboard", key: "layout", title: "On-screen keyboard layout", detail: "Choose the language and key arrangement.", keywords: "qwerty azerty qwertz language virtual keyboard", labels: &[], target: "keyboard-layout", subpage: "" },
    Setting { section: "keyboard", key: "size", title: "On-screen keyboard key size", detail: "Choose small, medium, or large touch keys.", keywords: "touch virtual keyboard size large", labels: &[], target: "keyboard-size", subpage: "" },
    Setting { section: "keyboard", key: "keyboard-layouts", title: "Keyboard layouts", detail: "Add, remove and reorder physical keyboard layouts.", keywords: "keyboard layout language input xkb qwerty azerty qwertz dvorak colemak add remove order variant", labels: &["Layouts"], target: "", subpage: "" },
    Setting { section: "keyboard", key: "keyboard-switch", title: "Switch keyboard layout shortcut", detail: "Choose the keys that change to the next keyboard layout.", keywords: "keyboard layout switch toggle shortcut alt shift caps lock group", labels: &["Switch layouts with"], target: "", subpage: "" },
    Setting { section: "keyboard", key: "keyboard-compose", title: "Compose key", detail: "Type accented letters and symbols with a compose key sequence.", keywords: "keyboard compose multi key accent special characters symbols", labels: &["Compose key"], target: "", subpage: "" },
    Setting { section: "keyboard", key: "keyboard-level3", title: "Key to choose the third level", detail: "Hold this key while you press another to type the third character on it. Default keeps the layout’s own key, often the right Alt key.", keywords: "keyboard third 3rd level altgr alt gr right alt lv3 accent special characters symbols superscript", labels: &["Key to choose the third level"], target: "", subpage: "" },
    Setting { section: "keyboard", key: "keyboard-esperanto", title: "Esperanto letters", detail: "Hold the third-level key and press c, g, h, j, s or u to type ĉ, ĝ, ĥ, ĵ, ŝ or ŭ. Choose that key above if your layout has none. Works on the first layout.", keywords: "keyboard esperanto superscript superscripts circumflex accent altgr third level letters qwerty dvorak colemak", labels: &["Esperanto letters"], target: "", subpage: "" },
    Setting { section: "keyboard", key: "keyboard-caps", title: "Caps Lock behavior", detail: "Make Caps Lock another key, such as Esc, or swap it with Esc.", keywords: "keyboard caps lock capslock escape esc swap backspace ctrl control super hyper disable remap vim emacs xkb options", labels: &["Caps Lock behavior"], target: "", subpage: "" },
    Setting { section: "keyboard", key: "keyboard-ctrl", title: "Ctrl position", detail: "Move Ctrl, for example onto Caps Lock. When this and Caps Lock behavior both change Caps Lock, choose only one of them.", keywords: "keyboard ctrl control caps lock swap nocaps alt win super position remap emacs xkb options", labels: &["Ctrl position"], target: "", subpage: "" },
    Setting { section: "keyboard", key: "keyboard-repeat-delay", title: "Key repeat delay", detail: "Choose how long to hold a key before it repeats.", keywords: "keyboard repeat delay hold typing milliseconds", labels: &["Repeat delay"], target: "", subpage: "" },
    Setting { section: "keyboard", key: "keyboard-repeat-rate", title: "Key repeat rate", detail: "Choose how quickly a held key repeats.", keywords: "keyboard repeat rate speed typing", labels: &["Repeat rate"], target: "", subpage: "" },
    Setting { section: "keyboard", key: "keyboard-numlock", title: "Turn on Num Lock at sign-in", detail: "Turn Num Lock on automatically when you sign in.", keywords: "keyboard num lock numlock number pad numpad keypad automatic startup", labels: &["Turn on Num Lock at sign-in"], target: "", subpage: "" },
    Setting { section: "keyboard", key: "devices", title: "Physical keyboard detection", detail: "Ignore receivers that incorrectly identify as keyboards.", keywords: "touch virtual keyboard receiver devices ignore", labels: &[], target: "keyboard-devices", subpage: "" },
    Setting { section: "input", key: "speed", title: "Pointer speed", detail: "Adjust mouse and touchpad movement speed per device.", keywords: "mouse touchpad sensitivity pointer cursor speed", labels: &[], target: "pointerSpeed", subpage: "" },
    Setting { section: "input", key: "polling", title: "Polling rate", detail: "Read the current mouse polling rate and adjust it on supported devices.", keywords: "mouse polling report rate frequency hz hertz usb razer libratbag", labels: &[], target: "pollingRate", subpage: "" },
    Setting { section: "input", key: "acceleration", title: "Acceleration", detail: "Choose adaptive acceleration or a flat movement multiplier.", keywords: "mouse touchpad pointer acceleration adaptive flat", labels: &[], target: "accelProfile", subpage: "" },
    Setting { section: "input", key: "primary", title: "Primary button", detail: "Swap left and right mouse buttons.", keywords: "mouse touchpad left handed primary button right", labels: &[], target: "leftHanded", subpage: "" },
    Setting { section: "input", key: "middle", title: "Emulate middle click", detail: "Press both mouse buttons to produce a middle click.", keywords: "mouse touchpad middle emulation", labels: &[], target: "middleEmulation", subpage: "" },
    Setting { section: "input", key: "natural", title: "Natural scrolling", detail: "Reverse the scrolling direction for the selected device.", keywords: "mouse touchpad natural reverse inverted scroll direction", labels: &[], target: "naturalScroll", subpage: "" },
    Setting { section: "input", key: "scroll_speed", title: "Scroll speed", detail: "Adjust wheel and touchpad scrolling speed.", keywords: "mouse touchpad wheel scroll speed multiplier", labels: &[], target: "scrollFactor", subpage: "" },
    Setting { section: "input", key: "scroll_method", title: "Scroll method", detail: "Choose two-finger scrolling, edge scrolling, or button scrolling.", keywords: "touchpad two finger edge scroll mouse wheel trackpoint button", labels: &[], target: "scrollMethod", subpage: "" },
    Setting { section: "input", key: "tap", title: "Tap to click", detail: "Configure one, two, and three-finger taps.", keywords: "touchpad tap click gesture fingers", labels: &[], target: "tap", subpage: "" },
    Setting { section: "input", key: "areas", title: "Physical click method", detail: "Use clickpad button areas or finger-count clicks.", keywords: "touchpad clickpad area click bottom left right finger", labels: &[], target: "clickMethod", subpage: "" },
    Setting { section: "input", key: "drag", title: "Tap and drag", detail: "Configure tap-and-drag and drag lock.", keywords: "touchpad tap drag lock gesture", labels: &[], target: "tapAndDrag", subpage: "" },
    Setting { section: "input", key: "gesture", title: "Multi-finger drag", detail: "Drag using three or four fingers on supported touchpads.", keywords: "touchpad gestures swipe three four finger drag", labels: &[], target: "threeFingerDrag", subpage: "" },
    Setting { section: "input", key: "touchpad_gestures", title: "Touchpad gestures", detail: "Choose what three- and four-finger swipes and four-finger pinches do.", keywords: "touchpad trackpad gestures swipe pinch three four finger workspace overview desktop", labels: &["Swipe & pinch gestures"], target: "touchpadGestures", subpage: "" },
    Setting { section: "input", key: "swipe_three", title: "Three-finger swipe", detail: "Swipe with three fingers to switch workspaces, open the window overview or show the desktop.", keywords: "touchpad trackpad gesture swipe three 3 finger workspace overview activities desktop left right up down", labels: &[], target: "gesture-swipe-3-left", subpage: "" },
    Setting { section: "input", key: "swipe_four", title: "Four-finger swipe", detail: "Swipe with four fingers to switch workspaces, open the window overview or show the desktop.", keywords: "touchpad trackpad gesture swipe four 4 finger workspace overview activities desktop left right up down", labels: &[], target: "gesture-swipe-4-left", subpage: "" },
    Setting { section: "input", key: "pinch_four", title: "Four-finger pinch", detail: "Pinch in or out with four fingers to run an action.", keywords: "touchpad trackpad gesture pinch zoom four 4 finger in out spread", labels: &[], target: "gesture-pinch-4-in", subpage: "" },
    Setting { section: "input", key: "window_drag", title: "Window dragging", detail: "Choose whether Super, Alt or either key moves and resizes windows when you drag.", keywords: "window move resize drag mouse super alt meta windows logo modifier key game games", labels: &["Hold this key and drag to move a window"], target: "windowDrag", subpage: "" },
    Setting { section: "input", key: "mouse_buttons", title: "Extra mouse buttons", detail: "Choose what the side and other extra mouse buttons do: a middle click, a keyboard shortcut, a command or application, or a desktop action.", keywords: "mouse button buttons extra side thumb back forward task middle click remap rebind bind map keyboard shortcut key command application app action macro", labels: &["Extra mouse buttons"], target: "mouseButtons", subpage: "" },
    Setting { section: "accessibility", key: "a11y-find-pointer-ctrl", title: "Show the pointer when Ctrl is pressed", detail: "Press and release Ctrl on its own to show rings around the pointer.", keywords: "accessibility a11y find locate where pointer cursor mouse ctrl control key ring rings highlight", labels: &["Show the pointer when Ctrl is pressed"], target: "a11y-find-pointer-ctrl", subpage: "" },
    Setting { section: "accessibility", key: "a11y-find-pointer-shake", title: "Enlarge the pointer when the mouse is shaken", detail: "Move the mouse quickly back and forth to make the pointer bigger for a moment.", keywords: "accessibility a11y find locate where pointer cursor mouse shake shaking bigger larger enlarge magnify grow", labels: &["Enlarge the pointer when the mouse is shaken"], target: "a11y-find-pointer-shake", subpage: "" },
    Setting { section: "shortcuts", key: "shortcuts-next-monitor", title: "Move window to the next or previous monitor", detail: "Super+Shift+Right and Super+Shift+Left move the focused window to the next or previous monitor, in the order of their connector names, while window tiling is off. Keyboard Shortcuts can change the keys.", keywords: "monitor monitors display displays screen next previous cycle move send window output shortcut key super shift left right arrow", labels: &["Add Shortcut…"], target: "", subpage: "" },
    Setting { section: "input", key: "snap_barrier", title: "Resistance at display borders", detail: "Stop the pointer at the border between two displays while dragging a window, so the window snaps to that edge.", keywords: "snap snapping window drag move monitor monitors display displays screen border edge edges barrier resistance sticky multi-monitor multiple dual second", labels: &["Resistance at display borders"], target: "snapBarrier", subpage: "" },
    Setting { section: "input", key: "typing", title: "Disable while typing", detail: "Prevent accidental touchpad movement while typing.", keywords: "touchpad palm rejection typing keyboard", labels: &[], target: "disableWhileTyping", subpage: "" },
    Setting { section: "input", key: "state", title: "Device state", detail: "Enable input or disable a touchpad while an external mouse is connected.", keywords: "mouse touchpad enable disable external connected", labels: &[], target: "sendEventsMode", subpage: "" },
    Setting { section: "lock", key: "wallpaper", title: "Lock screen wallpaper", detail: "Use the desktop wallpaper, a picture, slideshow, or solid color.", keywords: "lock screen background photo picture slideshow", labels: &[], target: "", subpage: "" },
    Setting { section: "lock", key: "blur", title: "Lock screen blur", detail: "Follow application appearance or choose a separate blur strength.", keywords: "lock screen blur frost strength", labels: &[], target: "", subpage: "" },
    Setting { section: "lock", key: "transparency", title: "Lock screen transparency", detail: "Adjust the sign-in panel transparency.", keywords: "lock screen opacity transparent", labels: &[], target: "", subpage: "" },
    Setting { section: "lock", key: "automatic", title: "Automatic locking", detail: "Set the idle delay; Keep Awake and idle inhibitors block automatic locking.", keywords: "lock screen timeout idle seconds security", labels: &[], target: "", subpage: "" },
    Setting { section: "lock", key: "unlock_without_password", title: "Unlock without a password", detail: "Anyone at this computer can unlock it. The lock screen still hides your desktop.", keywords: "lock screen unlock no password without password passwordless skip password auto unlock automatic unlock auto login autologin press enter click", labels: &["Unlock without a password"], target: "unlock_without_password", subpage: "" },
    Setting { section: "lock", key: "weather", title: "Lock screen weather", detail: "Show current conditions for the location saved in Weather settings.", keywords: "lock screen current weather location temperature", labels: &[], target: "", subpage: "" },
    Setting { section: "lock", key: "forecast", title: "Lock screen forecast", detail: "Show or hide the seven-day forecast on the lock screen.", keywords: "lock screen weather forecast 7 day seven days", labels: &[], target: "", subpage: "" },
    Setting { section: "lock", key: "pause_media", title: "Pause media when locking", detail: "Pause current playback or let it continue when the screen locks.", keywords: "lock screen media music video playback pause continue", labels: &[], target: "", subpage: "" },
    Setting { section: "lock", key: "media", title: "Lock screen media controls", detail: "Show the current media title and a play/pause button.", keywords: "lock screen title media music video play pause controls", labels: &[], target: "", subpage: "" },
    Setting { section: "audio", key: "outputs", title: "Output Devices", detail: "Choose speakers, headphones, volume, and the default output.", keywords: "sound playback speaker headphone headset volume mute balance channels", labels: &[], target: "", subpage: "outputs" },
    Setting { section: "audio", key: "inputs", title: "Input Devices", detail: "Choose a microphone and adjust recording volume.", keywords: "sound microphone mic input mute gain channels", labels: &[], target: "", subpage: "inputs" },
    Setting { section: "audio", key: "playback", title: "Playback", detail: "Adjust the volume and output of individual applications.", keywords: "sound app volume mixer routing", labels: &[], target: "", subpage: "playback" },
    Setting { section: "audio", key: "recording", title: "Recording", detail: "Choose the input used by recording applications.", keywords: "sound microphone app stream capture", labels: &[], target: "", subpage: "recording" },
    Setting { section: "audio", key: "configuration", title: "Configuration", detail: "Select an audio device profile.", keywords: "sound hardware card profile surround stereo hdmi", labels: &[], target: "", subpage: "configuration" },
    Setting { section: "audio", key: "loopbacks", title: "Loopbacks", detail: "Add or remove persistent virtual audio outputs.", keywords: "sound virtual device loopback redirect pipewire", labels: &["Add Loopback", "Loopbacks"], target: "", subpage: "loopbacks" },
    Setting { section: "bluetooth", key: "devices", title: "Known Devices", detail: "Connect, disconnect, forget, or trust Bluetooth devices.", keywords: "bluetooth pair pairing headset controller mouse keyboard trust remove", labels: &["Known Devices"], target: "", subpage: "" },
    Setting { section: "bluetooth", key: "add", title: "Add Device", detail: "Scan for nearby Bluetooth devices to pair.", keywords: "bluetooth scan discover new adapter", labels: &["Add Device", "Add device"], target: "", subpage: "" },
    Setting { section: "bluetooth", key: "receive", title: "Receive files", detail: "Accept files sent to this computer over Bluetooth.", keywords: "bluetooth receive incoming obex file transfer send to computer share", labels: &["Receive files"], target: "", subpage: "" },
    Setting { section: "printers", key: "printers", title: "Printers", detail: "See your printers, what they are doing and their ink or toner levels.", keywords: "printer printers print cups status ink toner paper", labels: &["Printers"], target: "printers", subpage: "" },
    Setting { section: "printers", key: "add", title: "Add Printer", detail: "Find a network or USB printer and set it up.", keywords: "printer add new install setup driver driverless ipp airprint usb network find", labels: &["Add Printer"], target: "add", subpage: "" },
    Setting { section: "printers", key: "queue", title: "Print queue", detail: "See waiting documents and cancel, hold, move or print them again.", keywords: "print queue jobs documents cancel hold release reprint spooler", labels: &["Print queue"], target: "queue", subpage: "" },
    Setting { section: "printers", key: "default", title: "Default printer", detail: "Choose the printer that is used unless you pick another.", keywords: "default printer main standard", labels: &["Make Default"], target: "printers", subpage: "" },
    Setting { section: "printers", key: "tray_icon", title: "Show the printer icon in the panel", detail: "Always, never, or only while printing or when a printer needs attention.", keywords: "printer tray icon panel dock status hide show", labels: &["Show the printer icon in the panel"], target: "tray_icon", subpage: "" },
    Setting { section: "printers", key: "notify_finished", title: "Notify when a document has finished printing", detail: "Show a notification when your document is printed.", keywords: "printer notification notify finished done printed", labels: &["Notify when a document has finished printing"], target: "notify_finished", subpage: "" },
    Setting { section: "printers", key: "notify_problems", title: "Notify when a printer needs attention", detail: "Show a notification when a printer is out of paper, jammed or offline.", keywords: "printer notification notify problem error paper jam toner ink offline attention", labels: &["Notify when a printer needs attention"], target: "notify_problems", subpage: "" },
    Setting { section: "network", key: "ethernet", title: "Ethernet/LAN", detail: "Manage wired network adapters and connections.", keywords: "network internet wired ethernet lan cable", labels: &["Ethernet/LAN"], target: "", subpage: "connections" },
    Setting { section: "network", key: "wifi", title: "Wi-Fi", detail: "Enable wireless adapters and connect to nearby networks.", keywords: "wifi wi fi wireless internet ssid password scan", labels: &["Wi-Fi"], target: "", subpage: "connections" },
    Setting { section: "network", key: "vpn", title: "VPN", detail: "Manage VPN connections and view externally managed tunnels.", keywords: "vpn wireguard openvpn mullvad tunnel private network", labels: &["VPN"], target: "", subpage: "connections" },
    Setting { section: "network", key: "saved", title: "Saved connections", detail: "Add or edit connection profiles, IP addresses, DNS, and routing.", keywords: "network ip ipv4 ipv6 dns dhcp proxy static route profile password", labels: &["Saved connections", "Search connections"], target: "search_entry", subpage: "saved" },
    Setting { section: "network", key: "add", title: "Add connection", detail: "Create a Wi-Fi, Ethernet, VPN, or virtual connection profile.", keywords: "new network bridge bond vlan vpn import", labels: &[], target: "add_button", subpage: "saved" },
    Setting { section: "displays", key: "resolution", title: "Resolution", detail: "Choose a monitor's resolution and refresh rate.", keywords: "display screen monitor resolution refresh rate hz mode", labels: &["Resolution", "Mode"], target: "", subpage: "" },
    Setting { section: "displays", key: "scale", title: "Scale Override", detail: "Change the size of text and controls on each monitor.", keywords: "display screen dpi scaling fractional zoom size", labels: &["Scale Override"], target: "", subpage: "" },
    Setting { section: "displays", key: "orientation", title: "Orientation", detail: "Rotate or flip a display.", keywords: "display rotation portrait landscape flip", labels: &["Orientation"], target: "", subpage: "" },
    Setting { section: "displays", key: "primary", title: "Primary", detail: "Choose the primary display.", keywords: "display primary main screen monitor", labels: &["Primary"], target: "", subpage: "" },
    Setting { section: "displays", key: "mirror", title: "Mirror another display", detail: "Show the same picture as another display, scaled to fit.", keywords: "display screen monitor mirror mirroring duplicate clone projector beamer tv same picture image presentation", labels: &["Mirror another display"], target: "", subpage: "" },
    Setting { section: "displays", key: "vrr", title: "Adaptive Sync (VRR)", detail: "Configure variable refresh rate for each monitor.", keywords: "display vrr freesync gsync g-sync adaptive sync variable refresh rate fullscreen automatic always off", labels: &["Adaptive Sync (VRR)"], target: "", subpage: "" },
    Setting { section: "displays", key: "color_profile", title: "SDR display profile", detail: "Assign a calibrated ICC display profile.", keywords: "display color colour icc icm profile photo video editing calibration gamut", labels: &["SDR display profile"], target: "", subpage: "" },
    Setting { section: "displays", key: "calibration", title: "Apply calibration curves", detail: "Apply the ICC profile’s video card calibration.", keywords: "display color vcgt gamma calibration curves", labels: &["Apply calibration curves"], target: "", subpage: "" },
    Setting { section: "displays", key: "color_depth", title: "SDR color depth", detail: "Choose 8-bit or 10-bit SDR output independently of HDR.", keywords: "display color bit depth 10 bit banding precision photo video", labels: &["SDR color depth"], target: "", subpage: "" },
    Setting { section: "displays", key: "hdr", title: "HDR", detail: "Configure high dynamic range and view reported peak brightness and reference white.", keywords: "display hdr high dynamic range colors nits luminance peak maximum brightness reference white", labels: &["HDR"], target: "", subpage: "" },
    Setting { section: "displays", key: "sdr_editing_hdr", title: "SDR editing with HDR…", detail: "Use SDR editing presets while keeping HDR enabled.", keywords: "sdr hdr rec709 srgb photo video white reference correction workspace", labels: &["SDR editing with HDR…"], target: "", subpage: "" },
    Setting { section: "displays", key: "hdr_calibration", title: "Calibrate HDR…", detail: "Set per-monitor HDR limits and SDR reference white.", keywords: "hdr calibration nits clipping peak full screen paper white luminance photo video editing", labels: &["Calibrate HDR…"], target: "", subpage: "" },
    Setting { section: "displays", key: "brightness", title: "Brightness", detail: "Adjust brightness on supported displays.", keywords: "display screen backlight dim light", labels: &["Brightness"], target: "", subpage: "" },
    Setting { section: "displays", key: "contrast", title: "Contrast", detail: "Adjust contrast on supported displays.", keywords: "display screen contrast ddc", labels: &["Contrast"], target: "", subpage: "" },
    Setting { section: "displays", key: "dim", title: "Automatically dim when idle", detail: "Dim supported displays after inactivity.", keywords: "display auto dim idle brightness timeout", labels: &["Automatically dim when idle"], target: "", subpage: "" },
    Setting { section: "displays", key: "identify", title: "Identify displays", detail: "Show a label on each connected display.", keywords: "display identify screen monitor arrange position", labels: &["Identify displays"], target: "", subpage: "" },
    Setting { section: "displays", key: "present_timing", title: "Present timing", detail: "Let games choose the exact moment each frame is shown.", keywords: "display game games gaming vulkan frame pacing present timing vsync v-sync vrr stutter fifo commit timing dxvk proton", labels: &["Present timing"], target: "", subpage: "" },
    Setting { section: "displays", key: "xwayland_scaling", title: "X11 apps scale themselves", detail: "X11 apps and games see the full resolution of scaled displays and draw sharp text instead of being enlarged. Turn this off if an X11 app looks too small.", keywords: "xwayland x11 scaling scale blurry sharp resolution games proton wine fractional hidpi dpi xft", labels: &["X11 apps scale themselves"], target: "", subpage: "" },
    Setting { section: "power", key: "profile", title: "Power profile", detail: "Choose performance, balanced, or power saving behavior.", keywords: "power performance balanced saver cpu energy", labels: &["Power profile"], target: "", subpage: "" },
    Setting { section: "power", key: "display_off", title: "Turn off display after", detail: "Set display-off delays for plugged-in and battery power.", keywords: "power screen monitor off blank idle timeout plugged battery", labels: &["Turn off display after"], target: "", subpage: "" },
    Setting { section: "power", key: "sleep", title: "Sleep after", detail: "Set automatic sleep delays for each power source.", keywords: "power suspend sleep idle timeout plugged battery", labels: &["Sleep after"], target: "", subpage: "" },
    Setting { section: "power", key: "sleep_mode", title: "Sleep mode", detail: "Choose suspend or hibernate behavior.", keywords: "power hibernate suspend sleep hybrid", labels: &["Sleep mode"], target: "", subpage: "" },
    Setting { section: "power", key: "lock", title: "Lock after", detail: "Lock the screen after inactivity.", keywords: "power lock screen security idle timeout", labels: &["Lock after"], target: "lock_choice", subpage: "" },
    Setting { section: "battery", key: "status", title: "Battery", detail: "View device battery levels, charging, and plugged-in status.", keywords: "battery charge charging full low peripheral bluetooth mouse keyboard", labels: &["Battery"], target: "", subpage: "" },
    Setting { section: "battery", key: "charge", title: "Maximum charge", detail: "Limit charging on supported laptop batteries.", keywords: "battery maximum charge limit threshold percent health lifespan eighty 80", labels: &["Maximum charge"], target: "", subpage: "" },
    Setting { section: "keepawake", key: "enabled", title: "Keep this session awake", detail: "Pause automatic dimming, display-off, and sleep.", keywords: "inhibit idle awake prevent sleep screensaver presentation caffeine", labels: &["Keep this session awake"], target: "", subpage: "" },
    Setting { section: "notifications", key: "dnd", title: "Do Not Disturb", detail: "Keep notifications in history without showing popups.", keywords: "notifications do not disturb dnd silent mute alerts", labels: &["Do Not Disturb"], target: "dnd_switch", subpage: "" },
    Setting { section: "notifications", key: "fullscreen", title: "Pause during fullscreen", detail: "Hide notification popups while fullscreen applications are focused.", keywords: "notifications fullscreen game gaming borderless popup", labels: &["Pause during fullscreen"], target: "fullscreen_switch", subpage: "" },
    Setting { section: "notifications", key: "dnd_duration", title: "Do Not Disturb duration", detail: "Turn on Do Not Disturb for 1 hour, until tomorrow, or until turned off.", keywords: "notifications do not disturb dnd duration hour tomorrow until timer silent", labels: &["Do Not Disturb duration", "For 1 hour", "Until tomorrow", "Until turned off"], target: "", subpage: "" },
    Setting { section: "notifications", key: "applications", title: "Application notifications", detail: "Mute notifications from individual applications.", keywords: "notifications applications apps per app mute silence block", labels: &["Applications", "Mute"], target: "", subpage: "" },
    Setting { section: "notifications", key: "duration", title: "Popup duration", detail: "Choose how long normal notification popups remain visible.", keywords: "notifications timeout duration seconds popup", labels: &["Popup duration"], target: "timeout_spin", subpage: "" },
    Setting { section: "notifications", key: "popup_size", title: "Notification size", detail: "How large notification popups are on screen.", keywords: "notifications popup size small medium large bigger smaller oversized huge too big scale avatar picture image", labels: &["Notification size"], target: "popup_size", subpage: "" },
    Setting { section: "notifications", key: "sounds", title: "Notification sounds", detail: "Play a sound for each kind of notification: the theme sound, another sound, a sound file of your own, or none.", keywords: "notifications sound sounds audio alert chime ding beep ping tone ringtone play custom file own wav ogg mp3 silent quiet mute message chat email critical theme wilhelm", labels: &["Sounds", "Play sounds"], target: "sounds_switch", subpage: "" },
    Setting { section: "notifications", key: "device_sounds", title: "Device connected and disconnected sounds", detail: "Play a sound when a USB or Bluetooth device, such as a controller, headset or drive, is connected or disconnected.", keywords: "device devices sound sounds usb bluetooth controller gamepad joystick headset headphones drive stick plug unplug plugged unplugged connect disconnect connected disconnected insert remove audio alert wilhelm", labels: &["Device connected", "Device disconnected"], target: "device_sounds", subpage: "" },
    Setting { section: "layout", key: "presets", title: "Desktop Layout", detail: "Apply a preset arrangement of the dock, panel and desktop.", keywords: "layout preset windows win taskbar start menu arrangement dock panel bar", labels: &["Desktop Layout"], target: "presets", subpage: "" },
    Setting { section: "theme", key: "wallpaper", title: "Wallpaper", detail: "Choose an image, video, placement, or background color for each display.", keywords: "theme background wallpaper picture photo video browse add remove desktop", labels: &["Image or video", "Placement", "Theme & Wallpaper"], target: "", subpage: "" },
    Setting { section: "theme", key: "slideshow", title: "Wallpaper slideshow", detail: "Change the wallpaper automatically, with pictures from a folder or ones you choose.", keywords: "wallpaper background slideshow slide show rotate rotation change cycle switch automatic automatically interval timer minutes hour daily random shuffle folder pictures photos next", labels: &["Slideshow", "Pictures from", "Change picture every", "Shuffle"], target: "slideshow", subpage: "" },
    Setting { section: "theme", key: "match", title: "Match wallpaper colors", detail: "Match the shell and applications to the wallpaper palette.", keywords: "theme palette accent automatic colors colour papirus folder", labels: &["Match wallpaper colors"], target: "match", subpage: "" },
    Setting { section: "theme", key: "accent_color", title: "Accent color", detail: "Choose the color of switches, sliders, selections and highlighted buttons when Match wallpaper colors is off.", keywords: "accent color colour highlight selection slider switch button tint custom pick choose theme application apps gtk", labels: &["Accent color"], target: "accent_color", subpage: "" },
    Setting { section: "theme", key: "apps_background_color", title: "Window background", detail: "Choose the background color of windows, menus and title bars when Match wallpaper colors is off.", keywords: "window background color colour application apps menu title bar titlebar custom pick choose theme dark light gtk", labels: &["Window background"], target: "apps_background_color", subpage: "" },
    Setting { section: "theme", key: "dock_transparency", title: "Dock transparency", detail: "Adjust dock transparency independently of application windows.", keywords: "theme dock bar panel opacity transparent", labels: &["Dock transparency"], target: "dock_transparency", subpage: "" },
    Setting { section: "theme", key: "app_transparency", title: "Application transparency", detail: "Adjust app and menu transparency while keeping text and icons opaque.", keywords: "theme app application window opacity transparent legibility", labels: &["Application transparency"], target: "apps_transparency", subpage: "" },
    Setting { section: "theme", key: "dock_frost", title: "Dock Blur", detail: "Blur the content behind the dock.", keywords: "theme dock panel bar frost frosted blur mica glass strength", labels: &["Blur"], target: "frosted", subpage: "" },
    Setting { section: "theme", key: "app_frost", title: "Application Blur", detail: "Blur the content behind applications and menus.", keywords: "theme app application window frost frosted blur mica glass strength", labels: &["Blur"], target: "apps_frosted", subpage: "" },
    Setting { section: "theme", key: "dock_frost_strength", title: "Dock Blur strength", detail: "Adjust the dock background blur strength.", keywords: "theme dock panel frost frosted blur mica strength", labels: &["Blur strength"], target: "frost_strength", subpage: "" },
    Setting { section: "theme", key: "app_frost_strength", title: "Application Blur strength", detail: "Adjust application background blur strength.", keywords: "theme app application window frost frosted blur mica strength", labels: &["Blur strength"], target: "apps_frost_strength", subpage: "" },
    Setting { section: "theme", key: "corners", title: "Rounded corners", detail: "Round application windows and desktop menus.", keywords: "theme application app round rounded corner square", labels: &["Rounded corners"], target: "apps_rounded_corners", subpage: "" },
    Setting { section: "behavior", key: "workspaces", title: "Number of workspaces", detail: "Choose how many virtual desktops are available across your monitors.", keywords: "desktop behavior behaviour workspace workspaces virtual desktops spaces count number add remove maximum limit", labels: &["Number of workspaces"], target: "workspace_count", subpage: "" },
    Setting { section: "behavior", key: "gapless", title: "Gapless", detail: "Remove spacing between tiled windows and at screen edges.", keywords: "desktop behavior behaviour tiling tile gapless gaps spacing windows snap edge margin", labels: &["Gapless"], target: "gapless_switch", subpage: "" },
    Setting { section: "behavior", key: "hot_corners", title: "Hot corners", detail: "Open Activities by hovering in selected screen corners.", keywords: "desktop behavior behaviour hot corner activities alt tab switch windows", labels: &["Hot corners"], target: "", subpage: "" },
    Setting { section: "behavior", key: "corner_delay", title: "Activation delay", detail: "Adjust the delay before a hot corner opens Activities.", keywords: "desktop hot corner delay speed milliseconds", labels: &["Activation delay"], target: "hot_corner_delay", subpage: "" },
    Setting { section: "behavior", key: "fullscreen_menu", title: "Menu hotkey in fullscreen", detail: "Allow the application menu shortcut in fullscreen applications.", keywords: "desktop menu hotkey shortcut fullscreen game borderless super windows key", labels: &["Menu hotkey in fullscreen"], target: "menu_hotkey_fullscreen", subpage: "" },
    Setting { section: "dock", key: "mode", title: "Layout mode", detail: "Choose a compact dock or a full-width bar.", keywords: "dock panel bar layout mode taskbar", labels: &["Layout mode"], target: "mode", subpage: "" },
    Setting { section: "dock", key: "monitor", title: "Show dock on", detail: "Select one monitor or clone the dock on all monitors.", keywords: "dock panel bar display monitor clone screen", labels: &["Show dock on"], target: "monitor", subpage: "" },
    Setting { section: "dock", key: "placement", title: "Placement", detail: "Choose screen edge and alignment for each dock.", keywords: "dock panel bar position edge alignment top bottom left right center", labels: &["Placement"], target: "", subpage: "" },
    Setting { section: "dock", key: "size", title: "Icon size", detail: "Adjust dock icon size.", keywords: "dock panel bar icon size pixels small large", labels: &["Icon size"], target: "size", subpage: "" },
    Setting { section: "dock", key: "icon_sizing", title: "Scale icons with the panel", detail: "Make a bar's icons as large as its height allows, or keep a fixed icon size.", keywords: "dock panel bar taskbar icon icons size scale scaling scaled follow fit height fixed", labels: &["Scale with panel", "Fixed size"], target: "icon_sizing", subpage: "" },
    Setting { section: "dock", key: "bar_height", title: "Bar height", detail: "Set the bar's height in pixels, or let it fit its contents.", keywords: "dock panel bar taskbar height size thickness thick thin tall short pixels automatic", labels: &["Bar height"], target: "bar_height", subpage: "" },
    Setting { section: "dock", key: "float", title: "Float mode", detail: "Keep a gap between the dock and screen edges.", keywords: "dock panel bar floating gap margin space edge", labels: &["Float mode"], target: "float_mode", subpage: "" },
    Setting { section: "dock", key: "corners", title: "Rounded corners", detail: "Round the dock outline.", keywords: "dock panel bar round rounded corner square", labels: &["Rounded corners"], target: "rounded_corners", subpage: "" },
    Setting { section: "dock", key: "autohide", title: "Auto-hide when inactive", detail: "Hide the dock until the pointer reaches the screen edge.", keywords: "dock panel bar auto hide autohide reveal inactive", labels: &["Auto-hide when inactive"], target: "auto_hide", subpage: "" },
    Setting { section: "dock", key: "behind", title: "Keep behind windows", detail: "Keep the dock behind windows and reveal it on hover outside fullscreen.", keywords: "dock panel bar fullscreen maximize hover behind windows", labels: &["Keep behind windows"], target: "fullscreen", subpage: "" },
    Setting { section: "dock", key: "dodge_windows", title: "Dodge windows", detail: "Stay visible until a window overlaps the dock, then hide.", keywords: "dock panel bar dodge windows intellihide intelligent smart auto hide autohide overlap overlapping cover covers covered maximized hide when window", labels: &["Dodge windows"], target: "dodge_windows", subpage: "" },
    Setting { section: "dock", key: "reveal_at_edge", title: "Reveal only at the screen edge", detail: "A hidden dock comes back only when the pointer touches the screen edge, not anywhere over its area.", keywords: "dock panel bar autohide auto hide auto-hide reveal show edge screen edge pointer hover unhide", labels: &["Reveal only at the screen edge"], target: "reveal_at_edge", subpage: "" },
    Setting { section: "dock", key: "reserve_space", title: "Reserve space for the dock", detail: "Keep maximized windows and desktop icons clear of the dock. An auto-hiding dock never reserves space.", keywords: "dock panel bar reserve space exclusive zone maximize maximized windows overlap cover desktop icons strut", labels: &["Reserve space for the dock"], target: "reserve_space", subpage: "" },
    Setting { section: "dock", key: "hover_style", title: "Hover style", detail: "How the button under the pointer stands out: a stronger highlight, an outline, or a slightly larger icon.", keywords: "dock panel bar hover highlight outline pop effect pointer mouse over button icon", labels: &["Hover style"], target: "hover_style", subpage: "" },
    Setting { section: "dock", key: "magnification_spread", title: "Magnification spread", detail: "How many icons beside the pointer grow too. Hovered icon only makes it clear which one a click opens.", keywords: "dock magnify magnification zoom spread neighbours neighbors icons grow enlarge wave macos", labels: &["Magnification spread"], target: "magnification_spread", subpage: "" },
    Setting { section: "dock", key: "application_display", title: "Application display", detail: "Show application icons or the focused window title.", keywords: "dock panel bar application icons focused title taskbar", labels: &["Application display"], target: "application_display", subpage: "" },
    Setting { section: "dock", key: "separate_app_dock", title: "Separate app dock", detail: "Move application controls out of a top bar. Choose left, right or bottom placement, full length, icon size, floating, rounded corners, transparency, blur, background color and auto-hide independently.", keywords: "dock panel bar separate sidebar launcher applications full height width transparency blur appearance color colour gray grey picker", labels: &["Separate app dock", "Use separate app dock"], target: "separate_app_dock", subpage: "" },
    Setting { section: "dock", key: "background_color", title: "Dock / bar background color", detail: "Choose a background color when wallpaper color matching is off.", keywords: "dock bar panel background color colour picker appearance", labels: &[], target: "background_color", subpage: "" },
    Setting { section: "dock", key: "bar_border", title: "Bar border", detail: "Show a border on any of the bar's top, bottom, left or right edges. Follow wallpaper colors or choose a custom color.", keywords: "dock panel bar border outline sides edges color colour matching custom picker", labels: &[], target: "bar_border_enabled", subpage: "" },
    Setting { section: "dock", key: "app_dock_group_layout", title: "App dock group positions and order", detail: "Position and reorder the separate dock's application menu, pinned apps, open windows, and Home, Settings and Trash independently of the bar.", keywords: "separate dock layout group position order move up down top left center bottom right pinned apps menu home trash", labels: &["App dock group positions and order"], target: "app_dock_layout_controls", subpage: "" },
    Setting { section: "dock", key: "groups", title: "Visible groups", detail: "Show or hide menu, pinned apps, workspaces, tray, applets, and clock groups.", keywords: "dock panel bar groups show hide pinned apps workspace tray weather menu clock home trash settings", labels: &["Visible groups"], target: "", subpage: "" },
    Setting { section: "dock", key: "media", title: "Media", detail: "Show what is playing in the panel, with playback controls. When off, the panel stops following media players.", keywords: "dock panel bar media music video player playback song now playing mpris controls enable disable show hide", labels: &[], target: "group_media", subpage: "" },
    Setting { section: "dock", key: "group_layout", title: "Group positions and order", detail: "Assign groups to Top/Left, Center or Bottom/Right and reorder them within each position.", keywords: "layout position order move groups up down top left center bottom right weather workspaces home trash pinned activities focused title clock time date media music playback tray default apps session", labels: &["Group positions and order", "Reset layout"], target: "", subpage: "" },
    Setting { section: "dock", key: "default_apps", title: "Always-visible applets", detail: "Choose which applet icons stay visible when the applets collapse.", keywords: "always visible applets icons more apps expand collapse system tray sound audio displays minimize maximize keep awake", labels: &["Always-visible applets", "Default apps", "Always visible"], target: "", subpage: "" },
    Setting { section: "dock", key: "tray", title: "System tray", detail: "Choose which running tray applications to always show to the left of the always-visible applets.", keywords: "system tray always show app icons more apps expand collapse applets default apps", labels: &["System tray", "Always show"], target: "", subpage: "" },
    Setting { section: "dock", key: "tray_icon_size", title: "System tray icon size", detail: "The size of the status icons, tray applications and More apps in the system tray.", keywords: "dock panel bar system tray icon icons size small medium large bigger larger tiny hard to see status indicators applets notification area more apps", labels: &[], target: "tray_icon_size", subpage: "" },
    Setting { section: "dock", key: "workspace_indicator", title: "Workspace indicator", detail: "Show each workspace as a dot, with the current one wider, or by its name.", keywords: "dock panel bar workspace workspaces indicator switcher pager dots pill names numbers virtual desktops", labels: &["Dots", "Names"], target: "workspace_indicator", subpage: "" },
    Setting { section: "dock", key: "app_menu_session", title: "Session buttons", detail: "Show lock, log out, sleep, restart and power off buttons in the bottom corner of the application menu.", keywords: "dock panel bar application menu start launcher session power lock log out logout sleep suspend restart reboot shut down shutdown power off switch user buttons", labels: &[], target: "app_menu_session", subpage: "" },
    Setting { section: "dock", key: "app_menu_style", title: "Application menu style", detail: "Categories lists applications by category. Start menu shows your favorite applications above an alphabetical list, with the session buttons along the bottom.", keywords: "dock panel bar application menu start menu launcher windows categories pinned favorites favourites alphabetical all apps super key style layout", labels: &["Application menu style"], target: "app_menu_style", subpage: "" },
    Setting { section: "dock", key: "app_menu_position", title: "Application menu position", detail: "Open the application menu centered on the screen, or at its button like a classic Start menu.", keywords: "dock panel bar application menu start menu launcher position place placement location where opens open next to beside above button corner left right centered center middle classic windows", labels: &["Application menu position"], target: "app_menu_position", subpage: "" },
    Setting { section: "dock", key: "middle_click", title: "Middle-click an application icon", detail: "What a middle click on an application in the dock or bar does. Home, Settings and Trash ignore it.", keywords: "dock panel bar taskbar middle click mouse button wheel close window close all windows new window application icon", labels: &["Middle-click an application icon"], target: "middle_click", subpage: "" },
    Setting { section: "dock", key: "desktop_shortcut", title: "Add Desktop Shortcut", detail: "Right-click an application in the dock, the bar or the application menu and choose Add Desktop Shortcut to put its launcher on the desktop.", keywords: "dock panel bar taskbar application menu start menu right click context menu desktop shortcut shortcuts launcher icon add copy create send to desktop file", labels: &[], target: "", subpage: "" },
    Setting { section: "dock", key: "notifications_button", title: "Notifications", detail: "Show Notifications as a button of its own in the panel instead of in the system tray.", keywords: "dock panel bar notifications bell notification center button applet tray separate own windows show hide", labels: &[], target: "group_notifications", subpage: "" },
    Setting { section: "dock", key: "showdesktop_button", title: "Minimize / restore windows", detail: "Show a button in the panel that minimizes or restores all windows, which you can place anywhere on the bar. The system tray keeps its own button too.", keywords: "dock panel bar show desktop peek minimize minimise restore all windows hide windows button applet separate own corner", labels: &[], target: "group_showdesktop", subpage: "" },
    Setting { section: "datetime", key: "automatic", title: "Automatic date & time", detail: "Synchronize the system clock online.", keywords: "date time automatic ntp clock sync network", labels: &["Automatic date & time"], target: "ntp_switch", subpage: "" },
    Setting { section: "datetime", key: "timezone", title: "Time zone", detail: "Choose the local time zone when automatic date and time is off.", keywords: "date time timezone zone city region local", labels: &["Time zone"], target: "timezone_entry", subpage: "" },
    Setting { section: "datetime", key: "time", title: "Time (24-hour)", detail: "Set the system time manually.", keywords: "date time manual hours minutes seconds clock", labels: &["Time (24-hour)"], target: "hour_spin", subpage: "" },
    Setting { section: "datetime", key: "date", title: "System date", detail: "Set the system date manually.", keywords: "date time calendar manual day month year", labels: &["System date"], target: "", subpage: "" },
    Setting { section: "datetime", key: "stack", title: "Stack time and date", detail: "Display the clock above the date or in one horizontal line.", keywords: "date time clock stacked horizontal vertical layout", labels: &["Stack time and date"], target: "clock_stack_switch", subpage: "" },
    Setting { section: "datetime", key: "show_date", title: "Show date", detail: "Show or hide the date in the dock clock.", keywords: "date time clock show hide date", labels: &["Show date"], target: "clock_show_date_switch", subpage: "" },
    Setting { section: "datetime", key: "show_year", title: "Show year", detail: "Show or hide the year in the dock date.", keywords: "date time clock show hide year", labels: &["Show year"], target: "clock_show_year_switch", subpage: "" },
    Setting { section: "datetime", key: "weekday", title: "Show day of the week", detail: "Show the weekday before the time and date.", keywords: "date time clock weekday day week monday sunday", labels: &["Show day of the week"], target: "clock_show_weekday_switch", subpage: "" },
    Setting { section: "datetime", key: "reverse", title: "Date before time", detail: "Reverse the order of the dock clock's date and time.", keywords: "date time clock reverse order position", labels: &["Date before time"], target: "clock_reverse_switch", subpage: "" },
    Setting { section: "datetime", key: "format", title: "Time format", detail: "Choose a 12-hour or 24-hour dock clock.", keywords: "date time clock format 12 24 hour am pm military", labels: &["Time format"], target: "clock_hour_combo", subpage: "" },
    Setting { section: "datetime", key: "order", title: "Date order", detail: "Choose the order of month, day, and year.", keywords: "date time clock format month day year mdy dmy ymd", labels: &["Date order"], target: "clock_date_combo", subpage: "" },
    Setting { section: "datetime", key: "separator", title: "Date separator", detail: "Choose slash, dash, or dot separators for the date.", keywords: "date time clock format separator slash dash dot", labels: &["Date separator"], target: "clock_separator_combo", subpage: "" },
    Setting { section: "language", key: "language", title: "Language", detail: "Choose the language used by the system and Tessel.", keywords: "language locale translation regional english spanish french german install", labels: &["Choose your language", "Language"], target: "", subpage: "" },
    Setting { section: "power", key: "dim_before_lock", title: "Dim screen before locking", detail: "Fade the screen out shortly before it locks.", keywords: "power dim fade screen lock idle warning", labels: &["Dim screen before locking"], target: "", subpage: "" },
    Setting { section: "power", key: "lid_battery", title: "Lid closed on battery", detail: "Choose what happens when the lid is closed on battery power.", keywords: "power lid laptop close closed battery suspend sleep hibernate nothing", labels: &["Lid closed on battery"], target: "", subpage: "" },
    Setting { section: "power", key: "lid_plugged", title: "Lid closed when plugged in", detail: "Choose what happens when the lid is closed while plugged in.", keywords: "power lid laptop close closed plugged ac charger suspend sleep nothing", labels: &["Lid closed when plugged in"], target: "", subpage: "" },
    Setting { section: "power", key: "power_button", title: "Power button", detail: "Choose what the power button does.", keywords: "power button key shutdown turn off suspend sleep hibernate menu", labels: &["Power button"], target: "", subpage: "" },
    Setting { section: "power", key: "low_battery", title: "Low battery", detail: "Choose when to warn that the battery is low.", keywords: "power battery low warning notification percent level", labels: &["Low battery"], target: "", subpage: "" },
    Setting { section: "power", key: "critical_battery", title: "Critical battery action", detail: "Choose what happens when the battery is almost empty.", keywords: "power battery critical warning notification hibernate shutdown suspend empty", labels: &["Critical battery action"], target: "", subpage: "" },
    Setting { section: "audio", key: "mic_meter", title: "Microphone level meter", detail: "See the input level while you speak to test a microphone.", keywords: "sound audio input level mic microphone peak meter test volume", labels: &["Microphone level meter"], target: "", subpage: "inputs" },
    Setting { section: "audio", key: "volume_step", title: "Volume key step", detail: "Choose how much each press of the volume keys raises or lowers the volume.", keywords: "sound audio volume step increment increase decrease raise lower louder quieter keys keyboard media hotkey percent percentage amount", labels: &["Volume key step"], target: "", subpage: "outputs" },
    Setting { section: "audio", key: "move_streams", title: "Move playing apps to the new default device", detail: "When you choose a new default output or input device, apps that are playing or recording move to it.", keywords: "sound audio default output input device speakers headset headphones microphone move switch follow change apps applications streams playing recording spotify browser pinned remembered", labels: &["Move playing apps to the new default device"], target: "", subpage: "outputs" },
    Setting { section: "audio", key: "tray_switch", title: "Switch output/input device from tray", detail: "Change the default output or input device from the tray menu.", keywords: "sound audio default output input device speakers headset headphones microphone dropdown tray switch", labels: &["Switch output/input device from tray"], target: "", subpage: "" },
    Setting { section: "network", key: "captive_portal", title: "Hotspot sign-in", detail: "Get a sign-in notification when a Wi-Fi network needs a captive portal login.", keywords: "network captive portal hotspot sign in login notification wifi public hotel airport", labels: &["Hotspot sign-in", "Captive portal", "Sign-in notification"], target: "", subpage: "" },
    Setting { section: "datetime", key: "first_weekday", title: "First day of the week", detail: "Choose the day that starts the week in calendars.", keywords: "date time calendar first day of week week start monday sunday saturday", labels: &["First day of the week"], target: "", subpage: "" },
    Setting { section: "datetime", key: "calendars", title: "Calendars", detail: "Subscribe to calendars and show their events.", keywords: "date time calendars ics ical events subscribe webcal online calendar", labels: &["Calendars"], target: "", subpage: "" },
    Setting { section: "behavior", key: "tiling", title: "Window tiling", detail: "Arrange windows automatically in tiles.", keywords: "desktop behavior tiling tile tiled windows automatic layout dwindle scrolling omarchy", labels: &["Window tiling"], target: "tiling_switch", subpage: "" },
    Setting { section: "behavior", key: "snap_layouts", title: "Snap layouts", detail: "Split a screen into areas that windows snap into.", keywords: "desktop behavior behaviour snap snapping layout layouts regions areas zones grid columns rows split merge remove custom editor edit on screen saved named thirds halves portrait vertical rotated ultrawide super-ultrawide monitor screen window fancyzones kde meta+t tiling editor super shift t full screen fullscreen layout editor shortcut", labels: &["Snap layouts"], target: "snap_layouts", subpage: "" },
    Setting { section: "behavior", key: "window_gap", title: "Window gap", detail: "Space between tiled and snapped windows, snap layout areas and the screen edges.", keywords: "desktop behavior behaviour tiling gap gaps padding spacing margin snap layout areas zones windows pixels gapless", labels: &["Window gap"], target: "gapless_switch", subpage: "" },
    Setting { section: "behavior", key: "window_previews", title: "Window previews in Alt+Tab", detail: "Show a picture of each window above its name. Icons show at once; the pictures follow while the switcher is open.", keywords: "desktop behavior behaviour alt tab alttab switcher window switcher switch windows preview previews thumbnail thumbnails picture pictures screenshot image", labels: &["Window previews in Alt+Tab"], target: "window_previews", subpage: "" },
    Setting { section: "behavior", key: "activities_overview", title: "Activities", detail: "Activities shows every open window at once. Open it with Super+Shift+W, the Activities button of the dock, a swipe up with three or four fingers, or a hot corner. Keyboard Shortcuts can change the key.", keywords: "desktop behavior activities overview all open windows expose exposé mission control task view present windows super shift w shortcut gnome kde", labels: &["Window Switcher"], target: "activities_overview", subpage: "" },
    Setting { section: "behavior", key: "window_positions", title: "Window positions", detail: "Save where an app's window is, and the app opens there the next time it starts.", keywords: "desktop behavior behaviour window windows position positions place placement remember restore open where monitor screen app rule rules force kwin discord browser second monitor size geometry", labels: &["Window positions"], target: "window_positions", subpage: "" },
    Setting { section: "behavior", key: "title_button_above", title: "Keep above button", detail: "Show a button in title bars that keeps the window above the others. Apps that draw their own title bar, such as most GNOME apps, cannot show it.", keywords: "desktop behavior behaviour window windows title bar titlebar button always on top above pin keep", labels: &["Keep above button"], target: "title_button_above", subpage: "" },
    Setting { section: "behavior", key: "title_button_desk", title: "All workspaces button", detail: "Show a button in title bars that pins the window to all workspaces. Apps that draw their own title bar, such as most GNOME apps, cannot show it.", keywords: "desktop behavior behaviour window windows title bar titlebar button pin sticky all workspaces desktops omnipresent", labels: &["All workspaces button"], target: "title_button_desk", subpage: "" },
    Setting { section: "behavior", key: "title_middle_click", title: "Middle click on a title bar", detail: "Apps that draw their own title bar, such as most GNOME apps, do not follow this.", keywords: "desktop behavior behaviour window windows title bar titlebar mouse middle click wheel button close minimize", labels: &["Middle click on a title bar"], target: "title_middle_click", subpage: "" },
    Setting { section: "behavior", key: "focus_stealing", title: "Prevent focus stealing", detail: "A window that asks for the focus gets it only if you have just used its app or the app that opened it. New windows are focused as usual.", keywords: "desktop behavior behaviour window windows focus attention stealing steal prevention activation raise popup", labels: &["Prevent focus stealing"], target: "focus_stealing", subpage: "" },
    Setting { section: "behavior", key: "workspace_rules", title: "Workspace rules", detail: "Open an app's windows on a chosen workspace.", keywords: "desktop behavior behaviour workspace workspaces virtual desktop rule rules assign app application window open launch start force move send i3 sway class app_id wm_class follow switch", labels: &["Workspace rules"], target: "workspace_rules", subpage: "" },
    Setting { section: "behavior", key: "focus_outline", title: "Focused window outline", detail: "Draw an outline around the focused window.", keywords: "desktop behavior focus focused window outline border highlight active", labels: &["Focused window outline"], target: "focus_outline_switch", subpage: "" },
    Setting { section: "behavior", key: "authentication", title: "Authentication", detail: "View the status of the administrator password prompt.", keywords: "desktop authentication polkit password prompt administrator agent", labels: &["Authentication"], target: "authentication_status", subpage: "" },
    Setting { section: "theme", key: "style", title: "Style (light/dark)", detail: "Choose a light or dark appearance.", keywords: "dark light mode color colour scheme theme style appearance", labels: &["Style (light/dark)"], target: "", subpage: "" },
    Setting { section: "theme", key: "icons", title: "Icons", detail: "Choose the icon theme used by the desktop and applications.", keywords: "theme icon icons icon theme papirus adwaita breeze folder symbols default", labels: &["Icons"], target: "icon_theme", subpage: "" },
    Setting { section: "theme", key: "cursor_theme", title: "Pointer", detail: "Choose the pointer theme used by the desktop and applications.", keywords: "theme pointer pointers cursor cursors mouse arrow xcursor appearance size", labels: &["Pointer"], target: "cursor_theme", subpage: "" },
    Setting { section: "theme", key: "font_interface", title: "Interface text", detail: "Choose the fonts used by the desktop and applications.", keywords: "theme font fonts interface text ui typeface family size gtk appearance", labels: &["Fonts", "Interface text"], target: "font_interface", subpage: "" },
    Setting { section: "theme", key: "font_document", title: "Document text", detail: "Choose the fonts used by the desktop and applications.", keywords: "theme font fonts document text serif reading typeface", labels: &["Document text"], target: "font_document", subpage: "" },
    Setting { section: "theme", key: "font_monospace", title: "Monospace text", detail: "Choose the fonts used by the desktop and applications.", keywords: "theme font fonts monospace fixed width terminal code programming typeface", labels: &["Monospace text"], target: "font_monospace", subpage: "" },
    Setting { section: "theme", key: "font_titlebar", title: "Window titles", detail: "Choose the fonts used by the desktop and applications.", keywords: "theme font fonts window title titlebar title bar decoration typeface", labels: &["Window titles"], target: "font_titlebar", subpage: "" },
    Setting { section: "theme", key: "font_manager", title: "Manage Fonts", detail: "Add fonts from files, folders or archives, or remove fonts you added.", keywords: "font manager fonts install font add font remove font uninstall font delete font installed fonts ttf otf ttc woff typeface typefaces zip archive folder", labels: &["Manage Fonts…", "Installed fonts"], target: "font_manager", subpage: "" },
    Setting { section: "layout", key: "previous", title: "Restore previous layout", detail: "Return to the layout used before the last change.", keywords: "layout preset restore previous undo revert", labels: &["Restore previous layout"], target: "previous", subpage: "" },
    Setting { section: "layout", key: "theme_packs", title: "Theme packs", detail: "Save your current look and apply it again later.", keywords: "theme themes pack packs save look rice preset layout style appearance colors icons fonts wallpaper backup restore my own", labels: &["Theme packs", "Save Current Look"], target: "theme_packs", subpage: "" },
    Setting { section: "layout", key: "desktop_trash", title: "Show Trash on the desktop", detail: "Show a Trash icon on the desktop to open, empty or drop files on. Hide Icons hides it too.", keywords: "trash bin recycle wastebasket rubbish deleted files desktop icon show hide empty", labels: &["Show Trash on the desktop"], target: "desktop_trash", subpage: "" },
    Setting { section: "layout", key: "desktop_icon_size", title: "Desktop icon size", detail: "Make the icons on the desktop small, medium or large, as in the desktop's Icon Size menu.", keywords: "desktop icons icon size small medium large big bigger smaller tiny huge zoom scale view", labels: &["Desktop icon size"], target: "desktop_icon_size", subpage: "" },
    Setting { section: "layout", key: "theme_packs_share", title: "Import or export a theme pack", detail: "Share your look as a file, or use one someone else made.", keywords: "theme themes pack share sharing export import file community rice download upload layout look save", labels: &["Import…", "Export…"], target: "theme_packs_import", subpage: "" },
    Setting { section: "keepawake", key: "duration", title: "Keep awake duration", detail: "Choose how long the session stays awake.", keywords: "inhibit idle awake duration time minutes hours until", labels: &["Duration"], target: "", subpage: "" },
    Setting { section: "lock", key: "battery", title: "Show battery level", detail: "Show the battery level on the lock screen.", keywords: "lock screen battery level charge percent", labels: &["Show battery level"], target: "battery", subpage: "" },
    Setting { section: "lock", key: "notifications", title: "Show new notification count", detail: "Show how many notifications arrived while the screen was locked.", keywords: "lock screen notifications count new unread", labels: &["Show new notification count"], target: "notifications", subpage: "" },
    Setting { section: "lock", key: "notification_names", title: "Show application names", detail: "Show which applications sent notifications while locked.", keywords: "lock screen notifications application names privacy", labels: &["Show application names"], target: "notification_names", subpage: "" },
    Setting { section: "capture", key: "copy_to_clipboard", title: "Copy screenshots to clipboard automatically", detail: "Every new screenshot is also placed on the clipboard as an image.", keywords: "screenshot capture clipboard copy paste image automatic", labels: &["Copy screenshots to clipboard automatically"], target: "", subpage: "" },
    Setting { section: "capture", key: "open_editor", title: "Open the editor after taking a screenshot", detail: "Annotate or crop each screenshot before sharing it. The notification Edit button always opens it.", keywords: "screenshot capture editor annotate edit crop draw", labels: &["Open the editor after taking a screenshot"], target: "", subpage: "" },
    Setting { section: "capture", key: "play_sound", title: "Play a sound when a screenshot is taken", detail: "A camera sound confirms every saved screenshot, also in full-screen games, where notifications wait until you leave the game.", keywords: "screenshot capture sound shutter audio cue beep click camera game games gaming fullscreen full-screen confirm", labels: &["Play a sound when a screenshot is taken"], target: "", subpage: "" },
    Setting { section: "capture", key: "remote_unattended", title: "Allow remote control without asking", detail: "Apps that ask to control this computer get the screen below without the screen picker. Any app on this computer can then see the screen and use the keyboard and pointer.", keywords: "remote control desktop unattended rustdesk vnc access screen share keyboard pointer mouse without asking confirm picker", labels: &["Allow remote control without asking"], target: "remote_unattended", subpage: "" },
    Setting { section: "capture", key: "remote_screen", title: "Remote control", detail: "Apps that ask to control this computer get the screen below without the screen picker. Any app on this computer can then see the screen and use the keyboard and pointer.", keywords: "remote control screen monitor output display unattended rustdesk which", labels: &["Screen"], target: "remote_screen", subpage: "" },
    Setting { section: "archive", key: "show_info_panel", title: "Show information panel", detail: "Show details about the selected entry beside the archive contents.", keywords: "archive manager ark zip information panel details sidebar", labels: &["Show information panel"], target: "show_info_panel", subpage: "" },
    Setting { section: "archive", key: "open_destination", title: "Open destination folder after extracting", detail: "Show the extracted files in the file manager.", keywords: "archive manager ark extract unpack open folder file manager", labels: &["Open destination folder after extracting"], target: "open_destination", subpage: "" },
    Setting { section: "archive", key: "close_after_extraction", title: "Close Archive Manager after extracting", detail: "Close the window once an extraction started from it finishes.", keywords: "archive manager ark extract unpack close quit window", labels: &["Close Archive Manager after extracting"], target: "close_after_extraction", subpage: "" },
    Setting { section: "archive", key: "preserve_paths", title: "Preserve paths when extracting", detail: "Recreate the folders stored in the archive.", keywords: "archive manager ark extract unpack folders paths flat", labels: &["Preserve paths when extracting"], target: "preserve_paths", subpage: "" },
    Setting { section: "archive", key: "extract_subfolder", title: "Extract into a subfolder", detail: "Create a folder named after the archive unless it holds a single folder.", keywords: "archive manager ark extract unpack subfolder folder automatic", labels: &["Extract into a subfolder"], target: "extract_subfolder", subpage: "" },
    Setting { section: "archive", key: "plugins", title: "Archive plugins", detail: "Enable or disable libarchive, 7-Zip, Info-ZIP and The Unarchiver.", keywords: "archive manager ark plugins backends 7z 7zip zip unzip rar unar libarchive formats", labels: &["Plugins"], target: "plugin-cli7z", subpage: "" },
    Setting { section: "archive", key: "internal_preview", title: "Use the internal previewer", detail: "Preview text and pictures inside Archive Manager; other files open in their application.", keywords: "archive manager ark preview viewer text image", labels: &["Use the internal previewer"], target: "internal_preview", subpage: "" },
    Setting { section: "archive", key: "preview_size", title: "Limit preview file size", detail: "Do not preview entries larger than the size below.", keywords: "archive manager ark preview size limit maximum megabytes", labels: &["Limit preview file size", "Maximum preview size (MB)"], target: "limit_preview_size", subpage: "" },
    Setting { section: "passwords", key: "saved", title: "Saved passwords", detail: "See, copy or delete the passwords applications saved.", keywords: "passwords keyring secrets wallet credentials saved logins browser git github ssh delete copy", labels: &["Saved passwords"], target: "saved", subpage: "" },
    Setting { section: "passwords", key: "import", title: "Import passwords", detail: "Bring in saved passwords from a KDE wallet or a GNOME keyring.", keywords: "passwords import kwallet kde wallet gnome keyring migrate kdewallet", labels: &["Import from a file"], target: "import", subpage: "" },
    Setting { section: "passwords", key: "status", title: "Protected by your login password", detail: "Saved passwords are encrypted on disk and unlocked when you sign in.", keywords: "passwords keyring lock unlock encrypted login password secret service", labels: &["Lock", "Unlock"], target: "status", subpage: "" },
    Setting { section: "systeminfo", key: "software", title: "Software", detail: "See the operating system, kernel, desktop and GTK versions.", keywords: "system information about this computer os operating system distribution version kernel linux desktop tessel tessel-wc wayland gtk", labels: &["Operating system", "Kernel version"], target: "software", subpage: "" },
    Setting { section: "systeminfo", key: "hardware", title: "Hardware", detail: "See the processor, memory, graphics, disk capacity and firmware.", keywords: "system information about this computer hardware cpu processor cores memory ram gpu graphics video card disk storage capacity firmware bios uefi manufacturer model", labels: &["Processor", "Memory", "Graphics"], target: "hardware", subpage: "" },
    Setting { section: "systeminfo", key: "device_name", title: "Device name", detail: "The name this computer uses on the network.", keywords: "system information device name hostname host name computer name pc name machine name network name", labels: &["Device name", "Network name"], target: "device_name", subpage: "" },
    Setting { section: "systeminfo", key: "rename", title: "Rename this device", detail: "Change the device name and the hostname other computers see.", keywords: "rename change set edit device name hostname host name computer name pc name machine name network name", labels: &["Rename…"], target: "rename", subpage: "" },
    Setting { section: "systeminfo", key: "copy", title: "Copy system information", detail: "Copy every detail as plain text for bug reports and support requests.", keywords: "system information copy clipboard bug report support specs", labels: &["Copy to Clipboard"], target: "copy", subpage: "" },
    Setting { section: "systeminfo", key: "monitor", title: "Open System Monitor", detail: "See running processes and how busy the processor, memory and disks are.", keywords: "system monitor task manager processes usage performance", labels: &["Open System Monitor"], target: "monitor", subpage: "" },
    Setting { section: "clipboard", key: "keep_clipboard", title: "Keep copied content after closing apps", detail: "Text and images you copy can still be pasted after the application you copied them from closes.", keywords: "clipboard copy paste keep persist history klipper manager closed application", labels: &["Keep copied content after closing apps"], target: "keep_clipboard", subpage: "" },
    Setting { section: "clipboard", key: "keep_primary", title: "Keep the middle-click selection", detail: "Also keep the last selected text for middle-click pasting after its application closes.", keywords: "clipboard primary selection middle click paste keep persist", labels: &["Keep the middle-click selection"], target: "keep_primary", subpage: "" },
    Setting { section: "clipboard", key: "skip_secrets", title: "Do not keep passwords", detail: "Copies that a password manager marks as secret disappear when it clears or closes them.", keywords: "clipboard password manager secret privacy keepassxc", labels: &["Do not keep passwords"], target: "skip_secrets", subpage: "" },
    Setting { section: "clipboard", key: "max_mb", title: "Largest copy to keep", detail: "Bigger copies, such as large images, are only available while their application is open.", keywords: "clipboard size limit maximum megabytes image large", labels: &["Largest copy to keep (MB)"], target: "max_mb", subpage: "" },
    Setting { section: "weather", key: "location", title: "Location", detail: "Choose the location used for weather reports.", keywords: "weather location city town zip postal latitude longitude forecast", labels: &["Location"], target: "", subpage: "" },
    Setting { section: "weather", key: "current_location", title: "Use current location", detail: "Use system location services to choose your weather location.", keywords: "weather current location automatic geolocation gps geoclue location services", labels: &["Use current location"], target: "", subpage: "" },
    Setting { section: "weather", key: "units", title: "Units", detail: "Choose temperature and measurement units.", keywords: "weather units celsius fahrenheit temperature metric imperial degrees", labels: &["Units", "Temperature units"], target: "", subpage: "" },
    Setting { section: "weather", key: "forecast", title: "Forecast", detail: "View the weather forecast for the selected location.", keywords: "weather forecast rain snow wind humidity conditions", labels: &["Forecast"], target: "", subpage: "" },
    Setting { section: "shortcuts", key: "shortcuts-list", title: "Keyboard shortcuts", detail: "View every shortcut for windows, workspaces, tiling, launchers, media and the system.", keywords: "keyboard shortcuts hotkeys keybindings keybinds keys bindings list super move window monitor display screen output", labels: &["Keyboard Shortcuts"], target: "", subpage: "" },
    Setting { section: "shortcuts", key: "shortcuts-search", title: "Change a shortcut", detail: "Assign a different key combination to one of your shortcuts.", keywords: "keyboard shortcut rebind remap change hotkey keybinding conflict", labels: &["Search shortcuts"], target: "", subpage: "" },
    Setting { section: "shortcuts", key: "shortcuts-reset", title: "Reset shortcuts", detail: "Put one shortcut, or all of them, back to the original keys.", keywords: "keyboard shortcuts reset restore default defaults original revert undo hotkey keybinding keybinds", labels: &["Reset All Shortcuts…"], target: "", subpage: "" },
    Setting { section: "shortcuts", key: "shortcuts-capture", title: "Screenshot and recording keys", detail: "Choose the keys that capture the screen, an area, a window or the workspace, and the key that starts and stops a recording.", keywords: "screenshot screen capture print screen printscreen prtsc prtscn key shortcut hotkey keybinding recording record area window workspace", labels: &["Search shortcuts"], target: "shortcuts-search", subpage: "" },
    Setting { section: "shortcuts", key: "shortcuts-custom", title: "Custom shortcuts", detail: "Add a shortcut that opens an application or runs a command.", keywords: "custom shortcut shortcuts add new own keybinding keybind hotkey hot key launch start open program application app command run", labels: &["Add Shortcut…"], target: "", subpage: "" },
    Setting { section: "shortcuts", key: "shortcuts-apps", title: "Application shortcuts", detail: "Choose which keys applications may use while other windows are in use.", keywords: "global shortcuts hotkeys hotkey keys background applications apps push to talk ptt mute microphone discord obs game portal permission", labels: &["Keyboard Shortcuts"], target: "", subpage: "" },
    Setting { section: "shortcuts", key: "shortcuts-overview", title: "Shortcut overview", detail: "Press Super + / to show every shortcut at any time.", keywords: "keyboard shortcuts cheat sheet overview help super slash", labels: &["Keyboard Shortcuts"], target: "search", subpage: "" },
    Setting { section: "systeminfo", key: "about-restart", title: "Restart desktop shell", detail: "Restart the dock, desktop shell and notifications without closing applications.", keywords: "restart reload desktop shell dock panel notifications frozen stuck", labels: &["Restart Desktop Shell…"], target: "restart", subpage: "" },
    Setting { section: "users", key: "users-name", title: "Your name", detail: "Change the full name shown for your account.", keywords: "user account full real name display name", labels: &["Full name"], target: "", subpage: "" },
    Setting { section: "users", key: "users-picture", title: "Account picture", detail: "Choose the picture shown for your account.", keywords: "user account avatar picture photo face icon", labels: &["Change picture"], target: "", subpage: "" },
    Setting { section: "users", key: "users-password", title: "Change password", detail: "Change your account password.", keywords: "user account password change login security", labels: &["Password", "Change Password…"], target: "", subpage: "" },
    Setting { section: "users", key: "users-others", title: "Other users", detail: "View the other accounts on this computer.", keywords: "users accounts administrator list people", labels: &["Other users"], target: "", subpage: "" },
    Setting { section: "defaultapps", key: "default-browser", title: "Web browser", detail: "Choose the application that opens web links.", keywords: "default apps applications browser web internet firefox chrome links http", labels: &["Web browser"], target: "", subpage: "" },
    Setting { section: "defaultapps", key: "default-mail", title: "Mail", detail: "Choose the application that opens email links.", keywords: "default apps applications mail email mailto client thunderbird", labels: &["Mail"], target: "", subpage: "" },
    Setting { section: "defaultapps", key: "default-files", title: "File manager", detail: "Choose the application that opens folders.", keywords: "default apps applications file manager folders directory files", labels: &["File manager"], target: "", subpage: "" },
    Setting { section: "defaultapps", key: "default-terminal", title: "Terminal", detail: "Choose the terminal used by the desktop and shortcuts.", keywords: "default apps applications terminal console shell command line", labels: &["Terminal"], target: "", subpage: "" },
    Setting { section: "defaultapps", key: "default-editor", title: "Text editor", detail: "Choose the application that opens text files.", keywords: "default apps applications text editor plain notes", labels: &["Text editor"], target: "", subpage: "" },
    Setting { section: "defaultapps", key: "default-images", title: "Image viewer", detail: "Choose the application that opens pictures.", keywords: "default apps applications image viewer photos pictures png jpeg", labels: &["Image viewer"], target: "", subpage: "" },
    Setting { section: "defaultapps", key: "default-video", title: "Video player", detail: "Choose the application that plays videos.", keywords: "default apps applications video player movies mp4 mkv", labels: &["Video player"], target: "", subpage: "" },
    Setting { section: "defaultapps", key: "default-music", title: "Music player", detail: "Choose the application that plays music.", keywords: "default apps applications music audio player songs mp3 flac", labels: &["Music player"], target: "", subpage: "" },
    Setting { section: "defaultapps", key: "default-documents", title: "Document viewer", detail: "Choose the application that opens PDF files and other documents.", keywords: "default apps applications document viewer pdf postscript djvu epub reader", labels: &["Document viewer"], target: "", subpage: "" },
    Setting { section: "defaultapps", key: "default-archives", title: "Archive manager", detail: "Choose the application that opens archives.", keywords: "default apps applications archive manager zip tar 7z rar compressed extract", labels: &["Archive manager"], target: "", subpage: "" },
    Setting { section: "autostart", key: "autostart-restore", title: "Reopen apps from the last session", detail: "Reopen the apps that were open when you last logged out, restarted or shut down.", keywords: "restore session reopen apps windows last session resume relog relogin log out restart shutdown save session remember open apps", labels: &["When you sign in"], target: "autostart-restore", subpage: "" },
    Setting { section: "autostart", key: "autostart-apps", title: "Startup apps", detail: "See the applications that start when you sign in and turn them on or off.", keywords: "autostart auto start startup start up login log in logon sign in boot launch at start launch on login run automatically open at login programs applications apps turn off disable enable", labels: &["Your startup apps"], target: "autostart-apps", subpage: "" },
    Setting { section: "autostart", key: "autostart-add", title: "Add a startup app", detail: "Start an application or a command automatically when you sign in.", keywords: "autostart auto start startup add new application program command script login log in sign in boot launch at start run automatically", labels: &["Add…"], target: "autostart-add", subpage: "" },
    Setting { section: "autostart", key: "autostart-system", title: "Startup programs from the system", detail: "Turn off programs that the system or other applications start when you sign in.", keywords: "autostart auto start startup system background programs tray applets agents login log in boot disable turn off stop", labels: &["Started by the system or other programs"], target: "autostart-system", subpage: "" },
    Setting { section: "accessibility", key: "a11y-text", title: "Text size", detail: "Make text in applications larger.", keywords: "accessibility a11y text size scaling font larger bigger zoom", labels: &["Text size"], target: "", subpage: "" },
    Setting { section: "accessibility", key: "a11y-contrast", title: "High contrast", detail: "Increase the contrast of controls and text.", keywords: "accessibility a11y high contrast visibility", labels: &["High contrast"], target: "", subpage: "" },
    Setting { section: "accessibility", key: "a11y-motion", title: "Reduce motion", detail: "Turn off animations.", keywords: "accessibility a11y reduce reduced motion animations effects", labels: &["Reduce motion"], target: "", subpage: "" },
    Setting { section: "accessibility", key: "a11y-cursor-size", title: "Cursor size", detail: "Choose the size of the mouse pointer.", keywords: "accessibility a11y cursor pointer mouse size", labels: &["Cursor size"], target: "", subpage: "" },
    Setting { section: "accessibility", key: "a11y-large-cursor", title: "Large cursor", detail: "Use a pointer that is easier to find.", keywords: "accessibility a11y large big cursor pointer mouse", labels: &["Large cursor"], target: "", subpage: "" },
    Setting { section: "accessibility", key: "a11y-screen-reader", title: "Screen reader", detail: "Read the screen aloud with Orca.", keywords: "accessibility a11y screen reader orca speech blind narrator", labels: &["Screen reader"], target: "", subpage: "" },
    Setting { section: "nightlight", key: "night-enabled", title: "Night light", detail: "Use warmer screen colors in the evening.", keywords: "night light blue light filter warm color temperature evening redshift wlsunset", labels: &["Night light"], target: "", subpage: "" },
    Setting { section: "nightlight", key: "night-schedule", title: "Night light schedule", detail: "Follow sunset and sunrise, or choose times.", keywords: "night light schedule sunset sunrise times automatic manual", labels: &["Schedule"], target: "", subpage: "" },
    Setting { section: "nightlight", key: "night-temperature", title: "Night light color temperature", detail: "Choose how warm the screen looks at night.", keywords: "night light color colour temperature warm kelvin", labels: &["Color temperature"], target: "", subpage: "" },
    Setting { section: "nightlight", key: "night-times", title: "Night light times", detail: "Choose when night light starts and ends.", keywords: "night light from to start end time manual", labels: &["Times"], target: "", subpage: "" },
    Setting { section: "daynight", key: "daynight-schedule", title: "Day and night schedule", detail: "Switch the wallpaper and the light or dark style at sunrise and sunset, or at times you choose.", keywords: "day night sunrise sunset dawn dusk evening morning automatic auto schedule timed time dark light mode style theme wallpaper background switch change polar", labels: &["Schedule"], target: "", subpage: "" },
    Setting { section: "daynight", key: "daynight-wallpapers", title: "Day and night wallpapers", detail: "Choose a wallpaper for the day and another for the night.", keywords: "day night wallpaper background picture image light dark bright evening", labels: &["Day wallpaper", "Night wallpaper"], target: "", subpage: "" },
    Setting { section: "daynight", key: "daynight-style", title: "Switch light and dark style", detail: "Use the light style during the day and the dark style at night.", keywords: "day night light dark mode style theme color colour scheme automatic switch sunset sunrise", labels: &["Switch light and dark style"], target: "", subpage: "" },
    Setting { section: "daynight", key: "daynight-location", title: "Day and night location", detail: "Use the Weather location, or enter a latitude and longitude, to follow sunrise and sunset.", keywords: "day night location latitude longitude coordinates place city sunrise sunset weather", labels: &["Location"], target: "", subpage: "" },
    Setting { section: "daynight", key: "daynight-times", title: "Day and night times", detail: "Choose when the day and the night start.", keywords: "day night start time times custom manual morning evening clock", labels: &["Times"], target: "", subpage: "" },
    Setting { section: "weather", key: "refresh", title: "Refresh", detail: "Update weather information.", keywords: "weather refresh update reload interval", labels: &["Refresh", "Refresh interval"], target: "", subpage: "" },
];

/// One section of the sidebar: (key, English name, icon, module group).
pub type Section = (&'static str, &'static str, &'static str, &'static str);

pub struct SearchIndex {
    /// key → (translated name, icon)
    pub sections: HashMap<&'static str, (String, &'static str)>,
    pub items: Vec<Setting>,
    /// Owned section-entry details ("Open {section} settings.").
    details: Vec<String>,
    documents: Vec<(usize, String, String, String)>,
}

impl SearchIndex {
    pub fn new(sections: &[Section], translate: &dyn Fn(&str) -> String) -> SearchIndex {
        let mut names = HashMap::new();
        for (key, name, icon, _module) in sections {
            names.insert(*key, (translate(name), *icon));
        }
        let mut items = Vec::new();
        let mut details = Vec::new();
        for (key, name, _icon, _module) in sections {
            // Python: "Open {section} settings.".format(section=translate(name)) — not translated itself.
            details.push(format!("Open {} settings.", translate(name)));
            items.push(Setting::new(key, "__section__", name, ""));
        }
        items.extend(SETTINGS.iter().filter(|item| names.contains_key(item.section)).cloned());
        let mut documents = Vec::new();
        for (index, item) in items.iter().enumerate() {
            let detail_source: &str = if index < details.len() { &details[index] } else { item.detail };
            let title = normalize(&translate(item.title));
            let english = normalize(item.title);
            let section = &names[item.section].0;
            let terms = [title.clone(), english.clone(), normalize(section), normalize(item.section),
                         normalize(&translate(detail_source)), normalize(detail_source), normalize(item.keywords)].join(" ");
            documents.push((index, title, english, terms));
        }
        SearchIndex { sections: names, items, details, documents }
    }

    /// The (untranslated) detail text of an item, as Python stored it.
    pub fn detail(&self, index: usize) -> &str {
        if index < self.details.len() { &self.details[index] } else { self.items[index].detail }
    }

    /// Matching item indices, best first.
    pub fn search_indices(&self, query: &str) -> Vec<usize> {
        let query = normalize(query);
        if query.is_empty() {
            return Vec::new();
        }
        let words: Vec<&str> = query.split(' ').collect();
        let mut matches: Vec<((u8, String, String, &'static str), usize)> = Vec::new();
        for (index, title, english, terms) in &self.documents {
            if !words.iter().all(|word| terms.contains(word)) {
                continue;
            }
            let names = [title.as_str(), english.as_str()];
            let token_prefixes = |text: &str| words.iter().all(|word| text.split_whitespace().any(|t| t.starts_with(word)));
            let rank = if names.contains(&query.as_str()) {
                0
            } else if names.iter().any(|n| n.starts_with(&query)) {
                1
            } else if names.iter().any(|n| token_prefixes(n)) {
                2
            } else if names.iter().any(|n| words.iter().all(|w| n.contains(w))) {
                3
            } else if token_prefixes(terms) {
                4
            } else {
                5
            };
            let item = &self.items[*index];
            matches.push(((rank, title.clone(), tessel_core::pyjson::casefold(&self.sections[item.section].0), item.key), *index));
        }
        matches.sort_by(|a, b| a.0.cmp(&b.0));
        matches.into_iter().map(|(_, index)| index).collect()
    }

    /// `--find`: the best `limit` matches as a JSON array of
    /// `{section, key, title, section_title, detail, icon}` (texts translated),
    /// for the panel's search.
    pub fn find_json(&self, query: &str, limit: usize, translate: &dyn Fn(&str) -> String) -> String {
        let hits: Vec<serde_json::Value> = self.search_indices(query).into_iter().take(limit).map(|index| {
            let item = &self.items[index];
            let (section_title, icon) = &self.sections[item.section];
            serde_json::json!({"section": item.section, "key": item.key, "title": translate(item.title),
                "section_title": section_title, "detail": translate(self.detail(index)), "icon": icon})
        }).collect();
        serde_json::Value::Array(hits).to_string()
    }

    pub fn search(&self, query: &str) -> Vec<&Setting> {
        self.search_indices(query).into_iter().map(|i| &self.items[i]).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::window::SECTIONS;
    use std::collections::HashSet;

    fn plain(text: &str) -> String { text.to_owned() }

    fn keys(index: &SearchIndex, query: &str) -> Vec<(&'static str, &'static str)> {
        index.search(query).iter().map(|s| (s.section, s.key)).collect()
    }

    #[test]
    fn find_json_lists_the_best_matches_for_the_panel() {
        let index = SearchIndex::new(SECTIONS, &plain);
        let hits: serde_json::Value = serde_json::from_str(&index.find_json("System tray icon size", 3, &plain)).unwrap();
        let hits = hits.as_array().unwrap();
        assert!(!hits.is_empty() && hits.len() <= 3);
        assert_eq!((hits[0]["section"].as_str(), hits[0]["key"].as_str()), (Some("dock"), Some("tray_icon_size")));
        assert_eq!(hits[0]["title"], "System tray icon size");
        assert!(hits[0]["section_title"].as_str().is_some_and(|s| !s.is_empty()) && hits[0]["icon"].as_str().is_some());
        assert_eq!(index.find_json("   ", 3, &plain), "[]");
    }

    #[test]
    fn every_registered_section_has_metadata_and_keys_are_unique() {
        let sections: HashSet<_> = SECTIONS.iter().map(|s| s.0).collect();
        assert_eq!(SETTINGS.iter().map(|s| s.section).collect::<HashSet<_>>(), sections);
        assert_eq!(SETTINGS.len(), SETTINGS.iter().map(|s| (s.section, s.key)).collect::<HashSet<_>>().len());
        assert!(SETTINGS.iter().all(|s| !s.title.is_empty() && !s.detail.is_empty()));
    }

    #[test]
    fn exact_control_label_ranks_before_synonyms_and_case_is_ignored() {
        let index = SearchIndex::new(SECTIONS, &plain);
        for query in ["Maximum charge", "MAXIMUM CHARGE", "  maximum   Charge  "] {
            assert_eq!(keys(&index, query)[0], ("battery", "charge"));
        }
        assert_eq!(index.search("Time format")[0].key, "format");
        assert_eq!(index.search("Audio")[0].key, "__section__");
        assert_eq!(keys(&index, "Volume key step")[0], ("audio", "volume_step"));
        assert_eq!(keys(&index, "Move playing apps to the new default device")[0], ("audio", "move_streams"));
        for query in ["move apps default device", "follow default output", "spotify headset"] {
            assert!(keys(&index, query).contains(&("audio", "move_streams")), "{query}: {:?}", keys(&index, query));
        }
        // The panel's Media switch is the first answer for "Media".
        assert_eq!(keys(&index, "Media")[0], ("dock", "media"));
        // The system tray (tray applications and applets in one group).
        assert_eq!(keys(&index, "System tray")[0], ("dock", "tray"));
        // The bar's height and the icon sizing that follows it.
        assert_eq!(keys(&index, "Bar height")[0], ("dock", "bar_height"));
        assert_eq!(keys(&index, "Scale with panel")[0], ("dock", "icon_sizing"));
        for query in ["panel height", "taskbar thickness"] {
            assert!(keys(&index, query).contains(&("dock", "bar_height")), "{query}");
        }
        assert!(keys(&index, "scale icons").contains(&("dock", "icon_sizing")));
        // Its icon size is the first answer for its own name.
        assert_eq!(keys(&index, "System tray icon size")[0], ("dock", "tray_icon_size"));
        for query in ["more apps", "applets", "tray"] {
            let found = keys(&index, query);
            assert!(found.contains(&("dock", "tray")) && found.contains(&("dock", "default_apps")), "{query}: {found:?}");
        }
    }

    #[test]
    fn the_wallpaper_slideshow_is_found_by_its_words() {
        let index = SearchIndex::new(SECTIONS, &plain);
        for query in ["slideshow", "rotate wallpaper", "change wallpaper automatic", "wallpaper interval", "random wallpaper", "shuffle", "wallpaper folder"] {
            assert!(keys(&index, query).contains(&("theme", "slideshow")), "{query}: {:?}", keys(&index, query));
        }
        assert_eq!(keys(&index, "Wallpaper slideshow")[0], ("theme", "slideshow"));
    }

    #[test]
    fn day_and_night_is_found_by_its_words() {
        let index = SearchIndex::new(SECTIONS, &plain);
        for (query, key) in [
            ("sunrise", "daynight-schedule"), ("sunset wallpaper", "daynight-schedule"), ("automatic dark mode", "daynight-style"),
            ("night wallpaper", "daynight-wallpapers"), ("Day wallpaper", "daynight-wallpapers"), ("latitude", "daynight-location"),
            ("Day and night schedule", "daynight-schedule"),
        ] {
            assert!(keys(&index, query).contains(&("daynight", key)), "{query}: {:?}", keys(&index, query));
        }
        assert_eq!(keys(&index, "Day and night schedule")[0], ("daynight", "daynight-schedule"));
    }

    #[test]
    fn common_synonyms_and_multiple_words_find_real_controls() {
        let index = SearchIndex::new(SECTIONS, &plain);
        for (query, section, key) in [
            ("microphone", "audio", "inputs"), ("volume", "audio", "outputs"),
            ("dns", "network", "saved"), ("hibernate", "power", "sleep_mode"),
            ("opacity app", "theme", "app_transparency"), ("hot corner", "behavior", "hot_corners"),
            ("24 hour", "datetime", "time"), ("timezone", "datetime", "timezone"),
            ("fahrenheit", "weather", "units"), ("wifi", "network", "wifi"),
            ("lock screen weather", "lock", "weather"), ("lock screen forecast", "lock", "forecast"),
            ("pause media", "lock", "pause_media"), ("lock screen media controls", "lock", "media"),
            ("icon theme", "theme", "icons"), ("papirus", "theme", "icons"),
            ("media", "dock", "media"), ("music player", "dock", "media"),
            ("tray", "dock", "tray_icon_size"), ("icon size", "dock", "tray_icon_size"),
            ("system tray", "dock", "tray_icon_size"), ("tray icon size", "dock", "tray_icon_size"),
            ("bigger tray icons", "dock", "tray_icon_size"),
            ("volume step", "audio", "volume_step"), ("volume increment", "audio", "volume_step"),
            ("volume keys percent", "audio", "volume_step"), ("louder", "audio", "volume_step"),
        ] {
            assert!(keys(&index, query).contains(&(section, key)), "{query}");
        }
        for query in ["gestures", "three finger swipe", "pinch", "swipe workspace"] {
            assert!(keys(&index, query).iter().any(|(section, _)| *section == "input"), "{query}");
        }
        assert_eq!(keys(&index, "Touchpad gestures")[0], ("input", "touchpad_gestures"));
        for query in ["alt drag", "move window", "super drag", "resize window"] {
            assert!(keys(&index, query).contains(&("input", "window_drag")), "{query}");
        }
        assert_eq!(keys(&index, "Window dragging")[0], ("input", "window_drag"));
        for query in ["snap", "window snapping", "monitor border", "display edge", "edge barrier", "resistance", "multi-monitor", "dual monitor"] {
            assert!(keys(&index, query).contains(&("input", "snap_barrier")), "{query}");
        }
        assert_eq!(keys(&index, "Resistance at display borders")[0], ("input", "snap_barrier"));
        for query in ["vrr", "adaptive sync", "freesync", "g-sync", "gsync", "variable refresh"] {
            assert!(keys(&index, query).contains(&("displays", "vrr")), "{query}");
        }
        for query in ["autostart", "startup", "start up", "login apps", "launch at start", "boot", "run at login", "sign in"] {
            assert!(keys(&index, query).contains(&("autostart", "autostart-apps")), "{query}");
        }
        assert_eq!(keys(&index, "Startup Apps")[0], ("autostart", "__section__"));
        assert_eq!(keys(&index, "Add a startup app")[0], ("autostart", "autostart-add"));
        for query in ["add startup command", "autostart script", "start program at login"] {
            assert!(keys(&index, query).contains(&("autostart", "autostart-add")), "{query}");
        }
        for query in ["disable autostart", "startup tray applets", "turn off startup programs"] {
            assert!(keys(&index, query).contains(&("autostart", "autostart-system")), "{query}");
        }
        for query in ["login screen rotation", "login primary display", "login monitor", "greeter rotate", "login screen display"] {
            assert!(keys(&index, query).contains(&("login", "login_displays")), "{query}");
        }
        for query in ["autologin", "auto login", "automatic sign in", "login without password", "sign in automatically",
                      "unlock keyring automatically", "autologin keyring"] {
            assert!(keys(&index, query).contains(&("login", "autologin")), "{query}");
        }
        for query in ["unlock without password", "lock screen no password", "passwordless lock", "skip password", "auto unlock",
                      "auto login", "lock screen passwordless", "unlock without a password"] {
            assert!(keys(&index, query).contains(&("lock", "unlock_without_password")), "{query}: {:?}", keys(&index, query));
        }
        assert_eq!(keys(&index, "Unlock without a password")[0], ("lock", "unlock_without_password"));
        assert_eq!(keys(&index, "Login screen displays")[0], ("login", "login_displays"));
        for query in ["custom shortcut", "add keybinding", "hotkey", "launch program", "shortcut to open an app"] {
            assert!(keys(&index, query).contains(&("shortcuts", "shortcuts-custom")), "{query}");
        }
        assert_eq!(keys(&index, "Custom shortcuts")[0], ("shortcuts", "shortcuts-custom"));
        for query in ["push to talk", "global shortcuts", "application shortcuts", "global hotkey"] {
            assert!(keys(&index, query).contains(&("shortcuts", "shortcuts-apps")), "{query}");
        }
        assert_eq!(keys(&index, "Application shortcuts")[0], ("shortcuts", "shortcuts-apps"));
        for query in ["screenshot", "print screen", "printscreen", "screenshot shortcut", "recording key"] {
            assert!(keys(&index, query).contains(&("shortcuts", "shortcuts-capture")), "{query}");
        }
        for query in ["screenshot sound", "shutter", "screenshot audio", "sound cue", "beep", "click", "fullscreen game screenshot", "screenshot game"] {
            assert!(keys(&index, query).contains(&("capture", "play_sound")), "{query}");
        }
        assert_eq!(keys(&index, "Play a sound when a screenshot is taken")[0], ("capture", "play_sound"));
        for query in ["notification sound", "custom notification sound", "sound file", "chime", "wilhelm", "message sound"] {
            assert!(keys(&index, query).contains(&("notifications", "sounds")), "{query}");
        }
        for query in ["controller unplugged sound", "usb sound", "bluetooth connected sound", "device disconnected", "plug in sound"] {
            assert!(keys(&index, query).contains(&("notifications", "device_sounds")), "{query}");
        }
        for query in ["device name", "hostname", "computer name", "rename", "rename computer", "change hostname", "pc name"] {
            assert!(keys(&index, query).contains(&("systeminfo", "rename")), "{query}");
        }
        assert_eq!(keys(&index, "Rename this device")[0], ("systeminfo", "rename"));
        for query in ["xwayland", "x11 scaling", "blurry games", "proton resolution", "wine hidpi", "fractional scaling x11", "xft dpi"] {
            assert!(keys(&index, query).contains(&("displays", "xwayland_scaling")), "{query}");
        }
        assert_eq!(keys(&index, "X11 apps scale themselves")[0], ("displays", "xwayland_scaling"));
        for (query, key) in [("reveal edge", "reveal_at_edge"), ("autohide screen edge", "reveal_at_edge"), ("reserve space", "reserve_space"),
                             ("maximize over dock", "reserve_space"), ("exclusive zone", "reserve_space"), ("hover highlight", "hover_style"),
                             ("hover outline", "hover_style"), ("pop", "hover_style"), ("magnification spread", "magnification_spread"),
                             ("zoom neighbours", "magnification_spread")] {
            assert!(keys(&index, query).contains(&("dock", key)), "{query}");
        }
        for query in ["dodge windows", "intellihide", "smart hide", "hide when windows overlap", "window covers dock"] {
            assert!(keys(&index, query).contains(&("dock", "dodge_windows")), "{query}");
        }
        for (title, key) in [("Dodge windows", "dodge_windows"), ("Reveal only at the screen edge", "reveal_at_edge"), ("Reserve space for the dock", "reserve_space"),
                             ("Hover style", "hover_style"), ("Magnification spread", "magnification_spread")] {
            assert_eq!(keys(&index, title)[0], ("dock", key), "{title}");
        }
        for (query, key) in [("start menu", "app_menu_style"), ("Application menu style", "app_menu_style"), ("alphabetical apps", "app_menu_style"),
                             ("Application menu position", "app_menu_position"), ("menu next to button", "app_menu_position"), ("start menu position", "app_menu_position"),
                             ("middle click", "middle_click"), ("Middle-click an application icon", "middle_click"),
                             ("desktop shortcut", "desktop_shortcut"), ("Add Desktop Shortcut", "desktop_shortcut"), ("launcher on desktop", "desktop_shortcut")] {
            assert!(keys(&index, query).contains(&("dock", key)), "{query}");
        }
        assert_eq!(keys(&index, "Device name")[0], ("systeminfo", "device_name"));
        assert!(index.search("not_a_real_setting_zyx").is_empty());
        assert!(index.search("").is_empty());
    }

    #[test]
    fn desktop_icon_size_is_found_by_its_words() {
        let index = SearchIndex::new(SECTIONS, &plain);
        for query in ["Desktop icon size", "desktop icons", "bigger desktop icons", "small icons", "large icons", "icon zoom"] {
            assert!(keys(&index, query).contains(&("layout", "desktop_icon_size")), "{query}");
        }
        assert_eq!(keys(&index, "desktop icon size")[0], ("layout", "desktop_icon_size"));
    }

    #[test]
    fn theme_packs_are_found_from_theme_and_layout_words() {
        let index = SearchIndex::new(SECTIONS, &plain);
        for query in ["theme pack", "save look", "rice", "export theme", "import theme", "share theme", "export layout", "save layout"] {
            assert!(keys(&index, query).iter().any(|(s, k)| *s == "layout" && k.starts_with("theme_packs")), "{query}");
        }
    }

    #[test]
    fn translated_titles_are_searchable_alongside_english() {
        let translate = |text: &str| match text {
            "Brightness" => "Luminosité".to_owned(),
            "Displays" => "Écrans".to_owned(),
            "Show date" => "Afficher la date".to_owned(),
            other => other.to_owned(),
        };
        let index = SearchIndex::new(SECTIONS, &translate);
        assert_eq!(index.search("LUMINOSITE")[0].key, "brightness");
        assert_eq!(index.search("brightness")[0].key, "brightness");
        assert_eq!(index.search("afficher la date")[0].key, "show_date");
        assert_eq!(normalize("Wi-Fi"), normalize("wi fi"));
    }

    #[test]
    fn the_font_manager_is_found_by_its_synonyms() {
        let index = SearchIndex::new(SECTIONS, &plain);
        for query in ["font manager", "install font", "add font", "remove font", "uninstall font", "ttf", "otf", "typeface", "install fonts"] {
            assert!(keys(&index, query).contains(&("theme", "font_manager")), "{query}");
        }
        assert_eq!(keys(&index, "Manage Fonts")[0], ("theme", "font_manager"));
    }

    #[test]
    fn unregistered_pages_are_not_offered_and_search_is_deterministic() {
        let sections: Vec<Section> = SECTIONS.iter().copied().filter(|s| s.0 != "weather").collect();
        let index = SearchIndex::new(&sections, &plain);
        assert!(!index.search("weather").iter().any(|s| s.section == "weather"));
        let full = SearchIndex::new(SECTIONS, &plain);
        assert_eq!(full.search("display"), full.search("display"));
    }
}
