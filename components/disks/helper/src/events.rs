//! JSON progress lines on stdout (DESIGN.md, "Helper protocol").

use serde_json::{json, Map, Value};
use std::io::Write;

/// Longest `output` text, in bytes.
const MAX_LINE: usize = 2000;

pub struct Events<'a> {
    out: &'a mut dyn Write,
    secrets: Vec<String>,
    broken: bool,
}

impl<'a> Events<'a> {
    pub fn new(out: &'a mut dyn Write) -> Events<'a> { Events { out, secrets: Vec::new(), broken: false } }

    /// Text that must never appear in any event (passphrases).
    pub fn add_secret(&mut self, secret: &str) {
        if !secret.is_empty() {
            self.secrets.push(secret.to_string());
        }
    }

    /// Whether writing to stdout has failed (the app went away).
    pub fn broken(&self) -> bool { self.broken }

    fn clean(&self, text: &str) -> String {
        let mut text = text.to_string();
        for secret in &self.secrets {
            if text.contains(secret.as_str()) {
                text = text.replace(secret.as_str(), "********");
            }
        }
        text
    }

    fn emit(&mut self, value: Value) {
        let mut line = value.to_string();
        line.push('\n');
        if self.out.write_all(line.as_bytes()).and_then(|_| self.out.flush()).is_err() {
            self.broken = true;
        }
    }

    pub fn step_running(&mut self, index: usize, description: &str, command: Option<&str>) {
        let mut map = Map::new();
        map.insert("event".into(), "step".into());
        map.insert("index".into(), index.into());
        map.insert("state".into(), "running".into());
        map.insert("description".into(), self.clean(description).into());
        if let Some(command) = command {
            map.insert("command".into(), self.clean(command).into());
        }
        self.emit(Value::Object(map));
    }

    pub fn progress(&mut self, index: usize, fraction: f64) {
        let fraction = (fraction.clamp(0.0, 1.0) * 1000.0).round() / 1000.0;
        self.emit(json!({"event": "progress", "index": index, "fraction": fraction}));
    }

    pub fn output(&mut self, index: usize, text: &str) {
        let mut text = self.clean(text);
        if text.len() > MAX_LINE {
            let mut cut = MAX_LINE;
            while !text.is_char_boundary(cut) {
                cut -= 1;
            }
            text.truncate(cut);
            text.push('…');
        }
        self.emit(json!({"event": "output", "index": index, "text": text}));
    }

    pub fn step_done(&mut self, index: usize) { self.emit(json!({"event": "step", "index": index, "state": "done"})) }

    pub fn step_failed(&mut self, index: usize, error: &str) {
        let error = self.clean(error);
        self.emit(json!({"event": "step", "index": index, "state": "failed", "error": error}))
    }

    pub fn finished(&mut self, ok: bool, completed: usize) { self.emit(json!({"event": "finished", "ok": ok, "completed": completed})) }

    /// A refused request: the only line written.
    pub fn refused(&mut self, error: &str) {
        let error = self.clean(error);
        self.emit(json!({"event": "finished", "ok": false, "completed": 0, "error": error}))
    }

    pub fn probe(&mut self, path: &str, used: Option<u64>, minimum: Option<u64>) {
        self.emit(json!({"event": "probe", "path": path, "used": used, "minimum": minimum}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_and_redaction() {
        let mut buffer = Vec::new();
        {
            let mut events = Events::new(&mut buffer);
            events.add_secret("s3cret");
            events.step_running(0, "Format /dev/sda2", Some("mkfs.ext4 -F /dev/sda2"));
            events.output(0, "echo s3cret here");
            events.output(0, &"x".repeat(5000));
            events.progress(1, 0.123456);
            events.step_failed(1, "bad s3cret");
            events.finished(false, 1);
            events.probe("/dev/sda2", Some(5), None);
        }
        let text = String::from_utf8(buffer).unwrap();
        assert!(!text.contains("s3cret"));
        let lines: Vec<Value> = text.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        assert_eq!(lines[0], json!({"event": "step", "index": 0, "state": "running", "description": "Format /dev/sda2",
                                    "command": "mkfs.ext4 -F /dev/sda2"}));
        assert_eq!(lines[2]["text"].as_str().unwrap().len(), MAX_LINE + '…'.len_utf8());
        assert_eq!(lines[3], json!({"event": "progress", "index": 1, "fraction": 0.123}));
        assert_eq!(lines[5], json!({"event": "finished", "ok": false, "completed": 1}));
        assert_eq!(lines[6], json!({"event": "probe", "path": "/dev/sda2", "used": 5, "minimum": null}));
    }
}
