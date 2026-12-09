use std::io;

fn main() {
    let arguments = std::env::args().skip(1).collect::<Vec<_>>();
    let stdin = io::stdin();
    let stdout = io::stdout();
    let result = host_native::process_one(
        &mut stdin.lock(),
        &mut stdout.lock(),
        &arguments,
        host_native::forward_to_desktop,
    );
    if let Err(error) = result {
        eprintln!("native messaging protocol failed: {error}");
        std::process::exit(1);
    }
}
