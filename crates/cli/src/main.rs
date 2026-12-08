//! `cdm get <url>`: download a file with the segmented engine.

use core_http::checksum::Checksum;
use core_http::downloader::{download, Event, OnChanged, Options, Outcome};
use core_http::limiter::{Limiter, Limits};
use core_http::net::Secret;
use core_http::sanitize::Collision;
use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

const USAGE: &str = "\
usage: cdm get <url> [options]

  -o, --output <dir>          folder for the file (default: current folder)
  -n, --name <file>           file name to use instead of the server's
  -c, --connections <n>       connections to start with (default 8)
      --max-connections <n>   most connections to grow to (default 32)
      --no-adaptive           keep exactly --connections
      --limit <bytes/s>       speed limit for this download
      --checksum <algo:hex>   verify, e.g. sha256:ab12... or md5:...
      --mirror <url>          another URL for the same file (repeatable)
  -H, --header <\"Name: v\">    extra request header (repeatable)
      --cookie <value>        Cookie header
      --collision <p>         rename (default) | overwrite | skip | ask
      --restart-if-changed    start over if the remote file changed
      --save-interval-ms <n>  how often progress is saved (default 5000)
      --quiet                 no progress line
";

fn fail(msg: &str) -> ExitCode {
    eprintln!("cdm: {msg}");
    ExitCode::from(2)
}

fn parse(args: Vec<String>) -> Result<(String, Options, bool), String> {
    let mut it = args.into_iter();
    let mut url = None;
    let mut o = Options::default();
    let mut quiet = false;
    let value = |it: &mut std::vec::IntoIter<String>, flag: &str| {
        it.next().ok_or_else(|| format!("{flag} needs a value"))
    };
    let num = |s: String, flag: &str| {
        s.parse::<u64>()
            .map_err(|_| format!("{flag} needs a number"))
    };
    while let Some(a) = it.next() {
        match a.as_str() {
            "-o" | "--output" => o.dest_dir = PathBuf::from(value(&mut it, &a)?),
            "-n" | "--name" => o.filename = Some(value(&mut it, &a)?),
            "-c" | "--connections" => o.connections = num(value(&mut it, &a)?, &a)?.max(1) as usize,
            "--max-connections" => {
                o.max_connections = num(value(&mut it, &a)?, &a)?.max(1) as usize
            }
            "--no-adaptive" => o.adaptive = false,
            "--limit" => {
                let n = num(value(&mut it, &a)?, &a)?;
                o.limits = Limits {
                    task: Some(Limiter::new(Some(n))),
                    global: None,
                };
            }
            "--checksum" => {
                let v = value(&mut it, &a)?;
                o.checksum = Some(
                    Checksum::parse(&v).ok_or("bad --checksum, use sha256:<hex> or md5:<hex>")?,
                );
            }
            "--mirror" => o.mirrors.push(value(&mut it, &a)?),
            "-H" | "--header" => {
                let v = value(&mut it, &a)?;
                let (n, val) = v.split_once(':').ok_or("--header needs \"Name: value\"")?;
                o.net
                    .headers
                    .push((n.trim().to_string(), Secret::new(val.trim())));
            }
            "--cookie" => o.net.cookie = Some(Secret::new(value(&mut it, &a)?)),
            "--collision" => {
                o.collision = match value(&mut it, &a)?.as_str() {
                    "rename" => Collision::Rename,
                    "overwrite" => Collision::Overwrite,
                    "skip" => Collision::Skip,
                    "ask" => Collision::Ask,
                    _ => return Err("--collision: rename | overwrite | skip | ask".into()),
                }
            }
            "--restart-if-changed" => o.on_changed = OnChanged::Restart,
            "--save-interval-ms" => {
                o.save_interval = Duration::from_millis(num(value(&mut it, &a)?, &a)?.max(10))
            }
            "--quiet" => quiet = true,
            "-h" | "--help" => return Err(String::new()),
            s if s.starts_with('-') => return Err(format!("unknown option {s}")),
            _ if url.is_none() => url = Some(a),
            _ => return Err("only one URL at a time".into()),
        }
    }
    Ok((url.ok_or("missing URL")?, o, quiet))
}

fn human(n: f64) -> String {
    const U: [&str; 4] = ["B", "KB", "MB", "GB"];
    let (mut v, mut i) = (n, 0);
    while v >= 1024.0 && i < U.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    format!("{v:.1} {}", U[i])
}

#[tokio::main]
async fn main() -> ExitCode {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) != Some("get") {
        eprint!("{USAGE}");
        return ExitCode::from(2);
    }
    args.remove(0);
    let (url, mut opts, quiet) = match parse(args) {
        Ok(v) => v,
        Err(e) if e.is_empty() => {
            print!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Err(e) => return fail(&e),
    };

    let cancel = opts.cancel.clone();
    tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            cancel.cancel();
        }
    });
    opts.events = Some(Arc::new(move |e| match e {
        Event::Progress {
            done,
            total,
            rate,
            connections,
        } if !quiet => {
            let pct = total
                .filter(|t| *t > 0)
                .map(|t| format!(" {:>3}%", done * 100 / t))
                .unwrap_or_default();
            eprint!(
                "\r{} of {}{pct}  {}/s  {connections} conn   ",
                human(done as f64),
                total.map_or("?".into(), |t| human(t as f64)),
                human(rate)
            );
            let _ = std::io::stderr().flush();
        }
        Event::Log(l) if !quiet => eprintln!("\r{l}"),
        _ => {}
    }));

    let result = download(&url, opts).await;
    if !quiet {
        eprintln!();
    }
    match result {
        Ok(Outcome::Completed(s)) => {
            println!("{}", s.path.display());
            ExitCode::SUCCESS
        }
        Ok(Outcome::Paused) => {
            eprintln!("cdm: paused; run the same command to resume");
            ExitCode::from(130)
        }
        Ok(Outcome::Skipped) => {
            eprintln!("cdm: file exists, skipped");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("cdm: {e}");
            ExitCode::FAILURE
        }
    }
}
