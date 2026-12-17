xdg-desktop-portal-tessel(5)

# NAME

xdg-desktop-portal-tessel - an xdg-desktop-portal backend for wlroots

# DESCRIPTION

xdg-desktop-portal-tessel (or xdpw for short) allows applications to request
screenshots and screencasts via xdg-desktop-portal in wlroots-based Wayland
compositors. It also implements the Background portal's backend, which has no
options.

xdpw will try to load the configuration file from these locations:

- $XDG_CONFIG_HOME/xdg-desktop-portal-tessel/$XDG_CURRENT_DESKTOP
- $XDG_CONFIG_HOME/xdg-desktop-portal-tessel/config
- /etc/xdg/xdg-desktop-portal-tessel/$XDG_CURRENT_DESKTOP
- /etc/xdg/xdg-desktop-portal-tessel/config

_$XDG_CONFIG_HOME_ defaults to _~/.config_.
_$XDG_CURRENT_DESKTOP_ can be a colon separated list. Each element of that list will be tried.

The configuration files use the INI file format. Example:

```
[screencast]
output_name=HDMI-A-1
max_fps=30
exec_before=disable_notifications.sh
exec_after=enable_notifications.sh
chooser_type=simple
chooser_cmd=slurp -f 'Monitor: %o' -or

[screenshot]
picker_cmd=/usr/bin/tessel-capture-picker
```

# SCREENCAST OPTIONS

These options need to be placed under the **[screencast]** section.

**output_name** = _name_
	Select which output will be screencast.

	This option is used with **chooser_type** = none. The list of available outputs
	can be obtained via **wayland-info**(1) (under the _wl_output_ section).

**max_fps** = _limit_
	Limit the number of frames per second to the provided rate.

	This is useful to reduce CPU usage when capturing frames at the output's
	refresh rate is unnecessary.

**exec_before** = _command_
	Execute _command_ before starting a screencast. The command will be executed within sh.

**exec_after** = _command_
	Execute _command_ after ending all screencasts. The command will be executed within sh.

**chooser_cmd** = _command_
	Run this command to select an output.

	For more details see **OUTPUT CHOOSER**.

**chooser_type** = _type_
	Specifies the input send to the chooser.

	The supported types are:
	- default: xdpw will try to use the first chooser found in the list of hardcoded choosers
	  (slurp, wmenu, wofi, rofi, bemenu, mew, fuzzel) and will fallback to an arbitrary output if none of those were found.
	- none: xdpw will allow screencast either on the output given by **output_name**, or if empty
	  an arbitrary output without further interaction.
	- simple, dmenu: xdpw will launch the chooser given by **chooser_cmd**. For more details
	  see **OUTPUT CHOOSER**.

**force_mod_linear** = _bool_
	Force buffers with implicit modifiers to be linear (experimental)

	Setting this option to 1 will force xdpw to allocate dma-bufs with implicit modifier as linear.
	This option shouldn't be required on single gpu setups, but can increase compatibility
	especially on setups with multiple gpus.

	This option is experimental and can be removed or replaced in future versions.

## OUTPUT CHOOSER

The chooser can be any program or script with the following behaviour:
- It returns any error code except 127. The error code 127 is internally used to signal
  that no command could be found and all output from it will be ignored.
- It returns a string on stdout, which is valid if it matches on of the the following:
   - For simple choosers:
     - The prefix "Monitor: " followed by the name of a valid output as given by **wayland-info**(1).
     - The prefix "Window: " followed by the ext-foreign-toplevel-list-v1 identifier as given by **lswt**(1).
   - For dmenu choosers: one of the lines provided via stdin.
   Everything else will be handled as declined by the user.
- To signal that the user has declined screencast, the chooser should exit without
  anything on stdout.

Supported types of choosers via the **chooser_type** option:
- simple: the chooser is just called without anything further on stdin.
- dmenu: the chooser receives a newline separated list (dmenu style) of outputs on stdin.

When the source selection belongs to a remote desktop session, the chooser's
environment contains **XDPW_CHOOSER_REMOTE_DESKTOP**, set to the bitmask of input
devices the session will control (1: keyboard, 2: pointer). Choosers should tell
the user that accepting also grants control of these devices.

# SCREENSHOT OPTIONS

These options need to be placed under the **[screenshot]** section.

**picker_cmd** = _program_
	The program that lets the user pick a colour (PickColor) or an area (interactive
	Screenshot). Default: **tessel-capture-picker** from _PATH_. It is run directly, not
	through a shell, so it is a program path without arguments. The environment variable
	**XDPW_SCREENSHOT_PICKER** overrides it.

	It is called as _program_ **--pick-color**, and prints one line _R G B_ (0 to 255),
	or as _program_ **--select-area --png** _FILE_, writes the selected area as a PNG image
	to _FILE_ and prints _X,Y WxH_. Exit status 0 means picked, 1 cancelled by the user,
	anything else an error.

Non-interactive screenshots are taken with **grim**(1). Screenshot files are written to
_$XDG_RUNTIME_DIR/xdg-desktop-portal-tessel/_, readable only by the user.

# SEE ALSO

**pipewire**(1)
