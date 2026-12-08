//! `cdm get <url>`: download a file. Everything goes through `core-api`: the CLI sends commands
//! and draws what the event stream reports, exactly as a GUI would.

use core_api::{AddRequest, Command, Engine, EngineConfig, EventKind};
use core_http::checksum::Checksum;
use core_http::downloader::{OnChanged, Options};
use core_http::sanitize::Collision;
use core_types::{AfterQueue, TaskState};
use std::io::Write;
use std::process::ExitCode;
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
      --after <action>        when done: nothing (default) | quit | sleep | shutdown
      --quiet                 no progress line
";

fn fail(msg: &str) -> ExitCode {
    eprintln!("cdm: {msg}");
    ExitCode::from(2)
}

struct Parsed {
    add: AddRequest,
    base: Options,
    after: AfterQueue,
    quiet: bool,
}

fn parse(args: Vec<String>) -> Result<Parsed, String> {
    let mut it = args.into_iter();
    let mut url = None;
    let mut add = AddRequest::new("", ".");
    let mut base = Options::default();
    let mut quiet = false;
    let mut after = AfterQueue::Nothing;
    let value = |it: &mut std::vec::IntoIter<String>, flag: &str| {
        it.next().ok_or_else(|| format!("{flag} needs a value"))
    };
    let num = |s: String, flag: &str| {
        s.parse::<u64>()
            .map_err(|_| format!("{flag} needs a number"))
    };
    while let Some(a) = it.next() {
        match a.as_str() {
            "-o" | "--output" => add.dest_dir = value(&mut it, &a)?,
            "-n" | "--name" => add.filename = Some(value(&mut it, &a)?),
            "-c" | "--connections" => {
                add.connections = Some(num(value(&mut it, &a)?, &a)?.max(1) as u32)
            }
            "--max-connections" => {
                base.max_connections = num(value(&mut it, &a)?, &a)?.max(1) as usize
            }
            "--no-adaptive" => base.adaptive = false,
            "--limit" => add.limit_bps = Some(num(value(&mut it, &a)?, &a)?),
            "--checksum" => {
                let v = value(&mut it, &a)?;
                base.checksum = Some(
                    Checksum::parse(&v).ok_or("bad --checksum, use sha256:<hex> or md5:<hex>")?,
                );
            }
            "--mirror" => base.mirrors.push(value(&mut it, &a)?),
            "-H" | "--header" => {
                let v = value(&mut it, &a)?;
                let (n, val) = v.split_once(':').ok_or("--header needs \"Name: value\"")?;
                add.headers
                    .push((n.trim().to_string(), val.trim().to_string()));
            }
            "--cookie" => add.cookie = Some(value(&mut it, &a)?),
            "--collision" => {
                base.collision = match value(&mut it, &a)?.as_str() {
                    "rename" => Collision::Rename,
                    "overwrite" => Collision::Overwrite,
                    "skip" => Collision::Skip,
                    "ask" => Collision::Ask,
                    _ => return Err("--collision: rename | overwrite | skip | ask".into()),
                }
            }
            "--restart-if-changed" => base.on_changed = OnChanged::Restart,
            "--save-interval-ms" => {
                base.save_interval = Duration::from_millis(num(value(&mut it, &a)?, &a)?.max(10))
            }
            "--after" => {
                after = match value(&mut it, &a)?.as_str() {
                    "nothing" => AfterQueue::Nothing,
                    "quit" => AfterQueue::Quit,
                    "sleep" => AfterQueue::Sleep,
                    "shutdown" => AfterQueue::Shutdown,
                    _ => return Err("--after: nothing | quit | sleep | shutdown".into()),
                }
            }
            "--quiet" => quiet = true,
            "-h" | "--help" => return Err(String::new()),
            s if s.starts_with('-') => return Err(format!("unknown option {s}")),
            _ if url.is_none() => url = Some(a),
            _ => return Err("only one URL at a time".into()),
        }
    }
    add.url = url.ok_or("missing URL")?;
    Ok(Parsed {
        add,
        base,
        after,
        quiet,
    })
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
    let Parsed {
        add,
        base,
        after,
        quiet,
    } = match parse(args) {
        Ok(v) => v,
        Err(e) if e.is_empty() => {
            print!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Err(e) => return fail(&e),
    };

    let engine = match Engine::start(EngineConfig {
        base,
        max_concurrent: 1,
        power: std::sync::Arc::new(core_api::power::SystemPower),
        ..Default::default()
    }) {
        Ok(e) => e,
        Err(e) => return fail(&e.to_string()),
    };
    let mut events = engine.subscribe();
    if after != AfterQueue::Nothing {
        let _ = engine.send(Command::SetAfterQueue { action: after });
    }
    let id = match engine.send(Command::Add(add)) {
        Ok(core_api::Reply::Added { id }) => id,
        Ok(_) => return fail("unexpected reply"),
        Err(e) => return fail(&e.to_string()),
    };

    let mut ctrl_c = Box::pin(tokio::signal::ctrl_c());
    let mut asked_to_pause = false;
    let mut code = ExitCode::FAILURE;
    loop {
        tokio::select! {
            _ = &mut ctrl_c, if !asked_to_pause => {
                asked_to_pause = true;
                let _ = engine.send(Command::Pause { id });
            }
            ev = events.recv() => {
                let Some(ev) = ev else { break };
                match ev.kind {
                    EventKind::Progress { id: i, done, total, rate, connections } if i == id && !quiet => {
                        let pct = total.filter(|t| *t > 0).map(|t| format!(" {:>3}%", done * 100 / t)).unwrap_or_default();
                        eprint!("\r{} of {}{pct}  {}/s  {connections} conn   ", human(done as f64), total.map_or("?".into(), |t| human(t as f64)), human(rate));
                        let _ = std::io::stderr().flush();
                    }
                    EventKind::Log { id: i, message } if i == id && !quiet => eprintln!("\r{message}"),
                    EventKind::Completed { id: i, path } if i == id => {
                        if !quiet { eprintln!(); }
                        println!("{path}");
                        code = ExitCode::SUCCESS;
                        if after == AfterQueue::Nothing {
                            break;
                        }
                    }
                    EventKind::QueueEmpty { action } => {
                        eprintln!("cdm: queue finished, {action:?} requested");
                        // give the engine's power thread time to launch the command
                        tokio::time::sleep(Duration::from_millis(500)).await;
                        break;
                    }
                    EventKind::StateChanged { id: i, state: TaskState::Failed, error } if i == id => {
                        if !quiet { eprintln!(); }
                        eprintln!("cdm: {}", error.unwrap_or_else(|| "failed".into()));
                        break;
                    }
                    EventKind::StateChanged { id: i, state: TaskState::Paused, .. } if i == id => {
                        if !quiet { eprintln!(); }
                        eprintln!("cdm: paused; run the same command to resume");
                        code = ExitCode::from(130);
                        break;
                    }
                    _ => {}
                }
            }
        }
    }
    engine.shutdown().await;
    code
}
