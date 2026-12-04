//! Read-only stdio MCP for host-selected HPROFs, diagnosis receipts, live recordings,
//! or a Shark report. Frozen tools cannot change their startup-selected sources.
//! This binary uses the memory library; the library does not compile its protocol.
mod args;
mod automated;
mod comparison;
mod projection;
mod protocol;
mod server;

use aps_platform::CancellationToken;
use serde_json::Value;
use std::io::{self, BufRead, Read, Write};

fn main() {
    if let Err(error) = run() {
        let _ = writeln!(io::stderr(), "aps-mcp: {error}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let options = args::args()?;
    let cancel = CancellationToken::new();
    let mut server = match options {
        args::Mode::Hprof(options) => {
            protocol::Server::Hprof(Box::new(server::McpServer::open(&options, &cancel)?))
        }
        mode => protocol::Server::Frozen(automated::FrozenEvidence::open(mode, &cancel)?),
    };
    let stdin = io::stdin();
    let mut stdout = io::BufWriter::new(io::stdout());
    // Limit allocation before JSON decoding, even when a client omits a newline.
    const MAX_INPUT_BYTES: usize = 1024 * 1024;
    let mut stdin = stdin.lock();
    let mut line = String::new();
    loop {
        line.clear();
        if (&mut stdin)
            .take((MAX_INPUT_BYTES + 1) as u64)
            .read_line(&mut line)
            .map_err(|error| error.to_string())?
            == 0
        {
            break;
        }
        if line.len() > MAX_INPUT_BYTES {
            return Err("MCP request exceeds the bounded input budget".into());
        }
        if line.trim().is_empty() {
            continue;
        }
        let request: Value = serde_json::from_str(&line).map_err(|_| "invalid JSON-RPC input")?;
        if request.get("id").is_none() {
            continue;
        }
        let response = protocol::dispatch(&mut server, &cancel, &request);
        serde_json::to_writer(&mut stdout, &response).map_err(|error| error.to_string())?;
        stdout.write_all(b"\n").map_err(|error| error.to_string())?;
        stdout.flush().map_err(|error| error.to_string())?;
    }
    Ok(())
}
