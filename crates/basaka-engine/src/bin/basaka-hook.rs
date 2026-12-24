//! `basaka-hook`: Claude Code hook shim.
//!
//! Invoked by the agent as `<basaka-hook> hook-forward`. Reads the hook JSON
//! from stdin and POSTs it to `BASAKA_HOOK_URL` with
//! `Authorization: Bearer $BASAKA_HOOK_TOKEN` within ~2 seconds so the agent
//! is never blocked. Exits 0 on a 2xx response, 1 otherwise. Never prints the
//! token or payload.

use std::io::Write;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "--version" || arg == "-V") {
        println!("basaka-hook {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    if args.iter().any(|arg| arg == "--help" || arg == "-h") {
        println!("usage: basaka-hook hook-forward");
        return;
    }
    if let Err(err) = basaka_engine::hooks::forward_stdin_to_engine() {
        let _ = writeln!(std::io::stderr(), "basaka-hook: {err}");
        std::process::exit(1);
    }
}
