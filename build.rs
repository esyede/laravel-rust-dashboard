use std::process::Command;

fn main() {
    println!("cargo::rerun-if-changed=database/migrations");
    println!("cargo::rerun-if-changed=database/schema");
    println!("cargo::rerun-if-env-changed=APP_VERSION");
    println!("cargo::rustc-env=APP_VERSION={}", version());
}

/// The version shown on the admin dashboard: `APP_VERSION` when the build
/// sets it (an image build has no Git history), else `git describe`, else
/// the package version.
fn version() -> String {
    if let Ok(version) = std::env::var("APP_VERSION")
        && !version.trim().is_empty()
    {
        return version.trim().to_string();
    }
    // A new commit or tag changes the description. A missing file would
    // rerun this script on every build, so only existing ones are watched.
    let branch = git(&["symbolic-ref", "-q", "HEAD"]);
    for path in ["HEAD", "refs/tags", "packed-refs"]
        .into_iter()
        .chain(branch.as_deref())
    {
        if let Some(file) = git(&["rev-parse", "--git-path", path])
            && std::path::Path::new(&file).exists()
        {
            println!("cargo::rerun-if-changed={file}");
        }
    }
    git(&["describe", "--tags", "--always", "--dirty"])
        .unwrap_or_else(|| std::env::var("CARGO_PKG_VERSION").unwrap_or_default())
}

fn git(args: &[&str]) -> Option<String> {
    let output = Command::new("git").args(args).output().ok()?;
    let text = String::from_utf8(output.stdout).ok()?.trim().to_string();
    (output.status.success() && !text.is_empty()).then_some(text)
}
