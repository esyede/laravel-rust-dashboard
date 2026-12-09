use std::ffi::OsString;
use std::process::ExitCode;

// mimalloc handles a server's many small, short-lived allocations across threads faster than the system allocator...
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn main() -> ExitCode {
    if let Some(arguments) = worker_arguments() {
        return rerun(arguments);
    }
    app::configure().run()
}

/// `queue:work` takes its concurrency only as a flag, which a container
/// without a shell cannot fill from the environment. Without the flag,
/// `QUEUE_CONCURRENCY` (from the environment or `.env`) supplies it.
fn worker_arguments() -> Option<Vec<OsString>> {
    let arguments: Vec<OsString> = std::env::args_os().collect();
    if arguments.get(1).is_none_or(|command| command != "queue:work")
        || arguments
            .iter()
            .any(|argument| argument.to_string_lossy().starts_with("--concurrency"))
    {
        return None;
    }
    let count = std::env::var("QUEUE_CONCURRENCY").ok().or_else(|| {
        let base = std::env::var("APP_BASE_PATH").unwrap_or_else(|_| ".".into());
        dotenvy::from_path_iter(std::path::Path::new(&base).join(".env"))
            .ok()?
            .filter_map(Result::ok)
            .find_map(|(key, value)| (key == "QUEUE_CONCURRENCY").then_some(value))
    })?;
    let count = count.trim();
    if count.is_empty() {
        return None;
    }
    let mut arguments = arguments;
    arguments.push(format!("--concurrency={count}").into());
    Some(arguments)
}

/// Runs the command again with the added flag, in place of this process
/// where the platform allows it, so signals still reach the worker.
fn rerun(arguments: Vec<OsString>) -> ExitCode {
    let Ok(program) = std::env::current_exe() else {
        return app::configure().run();
    };
    let mut command = std::process::Command::new(program);
    command.args(&arguments[1..]);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let error = command.exec();
        eprintln!("queue:work: {error}");
        ExitCode::FAILURE
    }
    #[cfg(not(unix))]
    match command.status() {
        Ok(status) => ExitCode::from(status.code().unwrap_or(1) as u8),
        Err(error) => {
            eprintln!("queue:work: {error}");
            ExitCode::FAILURE
        }
    }
}
