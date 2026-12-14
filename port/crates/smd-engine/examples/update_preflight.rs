//! Check portable packages without running them. A stable build can also
//! create a new unsigned draft for a separate signing process.
use std::path::Path;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let (release, draft) = match args.as_slice() {
        [dir] => (dir, None),
        [dir, flag, new] if flag == "--draft" => (dir, Some(Path::new(new))),
        _ => {
            eprintln!("Usage: update_preflight <release-directory> [--draft <new-directory>]");
            return ExitCode::from(2);
        }
    };
    match smd_engine::update::preflight(Path::new(release), draft) {
        Ok(report) => {
            eprintln!("Portable packages checked. No signature created or verified.");
            println!(
                "{}",
                serde_json::to_string_pretty(&report).expect("serializable report")
            );
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("Preflight failed: {error}");
            ExitCode::FAILURE
        }
    }
}
