//! `mc-capture` — a development tool, not part of the shipped server.
//!
//! * `proxy`: sits between a Minecraft client and a server, forwards all
//!   bytes untouched, and logs every framed packet (direction, state,
//!   packet id, sizes, payload hex) to a JSON Lines file. Compression is
//!   detected from the login-state Set Compression packet and payloads
//!   are logged decompressed.
//! * `summarize`: prints a per-packet table from a capture file, for
//!   diffing vanilla exchanges against our own.

mod extract;
mod summarize;
mod tap;

use std::path::PathBuf;

use tap::Direction;

pub use tap::State;

fn main() {
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some("proxy") => {
            let mut listen = "127.0.0.1:25567".to_string();
            let mut server = "127.0.0.1:25566".to_string();
            let mut out = PathBuf::from("captures/capture.jsonl");
            let mut label = String::new();
            let mut i = 0;
            let rest: Vec<String> = args.collect();
            while i < rest.len() {
                match rest[i].as_str() {
                    "--listen" => {
                        i += 1;
                        listen = rest
                            .get(i)
                            .cloned()
                            .unwrap_or_else(|| die("--listen needs a value"));
                    }
                    "--server" => {
                        i += 1;
                        server = rest
                            .get(i)
                            .cloned()
                            .unwrap_or_else(|| die("--server needs a value"));
                    }
                    "--out" => {
                        i += 1;
                        out = PathBuf::from(
                            rest.get(i)
                                .cloned()
                                .unwrap_or_else(|| die("--out needs a value")),
                        );
                    }
                    "--label" => {
                        i += 1;
                        label = rest.get(i).cloned().unwrap_or_default();
                    }
                    other => die(&format!("unknown proxy arg {other:?}")),
                }
                i += 1;
            }
            proxy(listen, server, out, label);
        }
        Some("summarize") => {
            let rest: Vec<String> = args.collect();
            let file = rest
                .first()
                .cloned()
                .unwrap_or_else(|| die("summarize needs a capture file"));
            let ids_only = rest.iter().any(|a| a == "--ids-only");
            summarize::run(&PathBuf::from(file), ids_only);
        }
        Some("extract") => {
            let rest: Vec<String> = args.collect();
            let file = rest
                .first()
                .cloned()
                .unwrap_or_else(|| die("extract needs a capture file"));
            let out = rest
                .iter()
                .position(|a| a == "--out")
                .and_then(|p| rest.get(p + 1))
                .map(PathBuf::from)
                .unwrap_or_else(|| die("extract needs --out <dir>"));
            extract::run(&PathBuf::from(file), &out);
        }
        other => die(&format!(
            "unknown command {other:?}; usage: mc-capture proxy|summarize|extract ..."
        )),
    }
}

fn die(msg: &str) -> ! {
    eprintln!("mc-capture: {msg}");
    std::process::exit(2);
}

fn proxy(listen: String, server: String, out: PathBuf, label: String) {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    if let Err(e) =
        runtime.block_on(async move { tap::run_proxy(&listen, &server, &out, &label).await })
    {
        eprintln!("mc-capture: proxy failed: {e}");
        std::process::exit(1);
    }
}

/// Marks a direction of the proxy stream for logging.
#[allow(dead_code)]
fn _direction_doc(_d: Direction) {}
