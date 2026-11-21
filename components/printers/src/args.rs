//! `tessel-printers [--settings | --popup [--popup-edge E] [--popup-offset N]]`.
//!
//! No arguments and `--settings` both open the manager window; `--popup` opens
//! the tray popup the dock asks for (`--popup-edge {top|bottom|left|right}`,
//! `--popup-offset <int>`, also as `--opt=value`).

pub const USAGE: &str = "usage: tessel-printers [-h] [--settings] [--popup] [--popup-edge {top,bottom,left,right}] [--popup-offset N]\n";

pub const HELP: &str = "usage: tessel-printers [-h] [--settings] [--popup] [--popup-edge {top,bottom,left,right}] [--popup-offset N]

Printers and the print queue.

options:
  -h, --help            show this help message and exit
  --settings            open the printer manager (the default)
  --popup               open the tray popup
  --popup-edge {top,bottom,left,right}
                        the screen edge the dock is on (default: bottom)
  --popup-offset N      distance of the popup from that edge (default: 76)
";

pub const EDGES: [&str; 4] = ["top", "bottom", "left", "right"];
pub const DEFAULT_EDGE: &str = "bottom";
pub const DEFAULT_OFFSET: i32 = 76;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Args {
    pub popup: bool,
    pub settings: bool,
    pub help: bool,
    pub edge: String,
    pub offset: i32,
}

impl Default for Args {
    fn default() -> Self {
        Self { popup: false, settings: false, help: false, edge: DEFAULT_EDGE.into(), offset: DEFAULT_OFFSET }
    }
}

/// Parse the words after argv[0]. `Err` is the message for stderr (exit 2).
pub fn parse(words: &[String]) -> Result<Args, String> {
    let mut args = Args::default();
    let mut index = 0;
    while index < words.len() {
        let word = words[index].as_str();
        let (flag, inline) = match word.split_once('=') {
            Some((flag, value)) if flag.starts_with("--") => (flag, Some(value.to_owned())),
            _ => (word, None),
        };
        let mut value = |name: &str| -> Result<String, String> {
            if let Some(value) = inline.clone() {
                return Ok(value);
            }
            index += 1;
            words.get(index).cloned().ok_or_else(|| format!("tessel-printers: error: argument {name}: expected one argument"))
        };
        match flag {
            "-h" | "--help" if inline.is_none() => args.help = true,
            "--settings" if inline.is_none() => args.settings = true,
            "--popup" if inline.is_none() => args.popup = true,
            "--popup-edge" => {
                let edge = value("--popup-edge")?;
                if !EDGES.contains(&edge.as_str()) {
                    return Err(format!("tessel-printers: error: argument --popup-edge: invalid choice: '{edge}' \
                                        (choose from 'top', 'bottom', 'left', 'right')"));
                }
                args.edge = edge;
            }
            "--popup-offset" => {
                let text = value("--popup-offset")?;
                args.offset = text.trim().parse::<i32>()
                    .map_err(|_| format!("tessel-printers: error: argument --popup-offset: invalid int value: '{text}'"))?;
            }
            "--settings" | "--popup" | "-h" | "--help" => {
                return Err(format!("tessel-printers: error: argument {flag}: ignored explicit argument '{}'",
                                   inline.unwrap_or_default()));
            }
            other => return Err(format!("tessel-printers: error: unrecognized arguments: {other}")),
        }
        index += 1;
    }
    if args.popup && args.settings {
        return Err("tessel-printers: error: argument --settings: not allowed with argument --popup".into());
    }
    Ok(args)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(list: &[&str]) -> Vec<String> { list.iter().map(|w| w.to_string()).collect() }

    #[test]
    fn defaults_settings_and_popup_placement() {
        assert_eq!(parse(&[]).unwrap(), Args::default());
        assert!(parse(&words(&["--settings"])).unwrap().settings);
        let popup = parse(&words(&["--popup", "--popup-edge", "top", "--popup-offset", "40"])).unwrap();
        assert_eq!((popup.popup, popup.edge.as_str(), popup.offset), (true, "top", 40));
        let inline = parse(&words(&["--popup", "--popup-edge=left", "--popup-offset=-3"])).unwrap();
        assert_eq!((inline.edge.as_str(), inline.offset), ("left", -3));
        assert!(parse(&words(&["-h"])).unwrap().help);
        assert!(HELP.starts_with(USAGE.trim_end()));
    }

    #[test]
    fn errors_name_the_argument() {
        for (list, needle) in [
            (&["--popup-edge", "middle"][..], "invalid choice: 'middle'"),
            (&["--popup-offset", "x"], "invalid int value: 'x'"),
            (&["--popup-offset"], "expected one argument"),
            (&["--bogus"], "unrecognized arguments: --bogus"),
            (&["--popup", "--settings"], "not allowed with"),
            (&["--popup=1"], "ignored explicit argument '1'"),
            (&["extra"], "unrecognized arguments: extra"),
        ] {
            let error = parse(&words(list)).unwrap_err();
            assert!(error.contains(needle), "{list:?}: {error}");
        }
    }
}
