//! tessel-disks-helper: see ../../DESIGN.md, "Safety rules" and "Helper protocol".
//!
//! Run as root by `pkexec /usr/lib/tessel/tessel-disks-helper` (polkit action
//! `org.tessel.disks.apply`). Reads one JSON request (at most 1 MiB) on stdin,
//! checks it completely, then runs the steps, writing JSON progress lines on
//! stdout. Exit status: 0 all steps done, 1 a step failed, 2 request refused.
//!
//! Every program and option comes from the fixed tables in `argv`; programs run
//! without a shell, with a cleared environment. This binary has no environment
//! or flag overrides: tests inject fake /dev, /sys and /proc trees and a fake
//! command runner through `cfg(test)` code only.

mod argv;
mod copy;
mod events;
mod exec;
mod fsinfo;
mod probe;
mod request;
mod run;
mod sysfs;
mod validate;

#[cfg(test)]
mod testutil;
#[cfg(test)]
mod tests;

use std::io::{Read, Write};

pub const MAX_REQUEST: u64 = 1 << 20;

/// The whole helper for given roots and runner; returns the exit status.
pub fn app(roots: &sysfs::Roots, runner: &mut dyn run::CommandRunner, euid: u32, argc: usize, input: &mut dyn Read,
           out: &mut dyn Write) -> i32 {
    let mut events = events::Events::new(out);
    if euid != 0 || argc != 1 {
        events.refused("administrator authorization is required");
        return 2;
    }
    let mut raw = Vec::new();
    if input.take(MAX_REQUEST + 1).read_to_end(&mut raw).is_err() {
        events.refused("cannot read the request");
        return 2;
    }
    if raw.len() as u64 > MAX_REQUEST {
        events.refused("the request is larger than 1 MiB");
        return 2;
    }
    let request = match request::parse(&raw) {
        Ok(request) => request,
        Err(error) => {
            events.refused(&error);
            return 2;
        }
    };
    // The raw request holds passphrases; it is not needed any more.
    // SAFETY: volatile writes to bytes of a live Vec, so the zeroing is not optimised away.
    raw.iter_mut().for_each(|b| unsafe { std::ptr::write_volatile(b, 0) });
    match request {
        request::Request::Probe(items) => probe::run(roots, runner, &items, &mut events),
        request::Request::Apply { expect, steps } => {
            for step in &steps {
                if let tessel_disks_engine::steps::Step::FormatEncrypted { passphrase, .. } = step {
                    events.add_secret(passphrase);
                }
            }
            match validate::plan(roots, runner, &expect, &steps) {
                Ok(plan) => exec::run(roots, runner, &plan, &steps, &mut events),
                Err(error) => {
                    events.refused(&error);
                    2
                }
            }
        }
    }
}

fn main() {
    // SAFETY: umask and geteuid have no failure modes.
    let euid = unsafe {
        libc::umask(0o077);
        libc::geteuid()
    };
    let argc = std::env::args_os().count();
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let code = app(&sysfs::Roots::system(), &mut run::RealRunner, euid, argc, &mut stdin.lock(), &mut stdout.lock());
    std::process::exit(code);
}
