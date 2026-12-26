//! Runs as `cargo install-app`: builds Spek.app and puts it in /Applications, or in another folder
//! given as an argument.

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::{env, fs};

fn main() -> ExitCode {
    let folder = env::args_os().nth(1).map_or("/Applications".into(), PathBuf::from);
    match install(&folder) {
        Ok(app) => {
            println!("Installed {}", app.display());
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("install-app: {error}");
            ExitCode::FAILURE
        }
    }
}

fn install(folder: &Path) -> Result<PathBuf, String> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().expect("xtask is inside the project");
    let installed = folder.join("Spek.app");
    let built = root.join("target/Spek.app");
    if !folder.is_dir() {
        return Err(format!("there is no folder at {}", folder.display()));
    }
    run(&mut Command::new(root.join("scripts/bundle.sh")))?;

    // The original Spek has the same name, and isn't ours to delete.
    if installed.exists() && bundle_id(&installed) != bundle_id(&built) {
        let installed = installed.display();
        return Err(format!("{installed} is a different app; move it away and try again"));
    }
    // Copied under another name first, so a failed copy leaves the old version in place.
    let copy = folder.join(".Spek.app.new");
    remove(&copy)?;
    run(Command::new("/usr/bin/ditto").args([&built, &copy]))?;
    remove(&installed)?;
    fs::rename(&copy, &installed)
        .map_err(|error| format!("can't write {}: {error}", installed.display()))?;
    Ok(installed)
}

fn run(command: &mut Command) -> Result<(), String> {
    let name = command.get_program().to_string_lossy().into_owned();
    match command.status() {
        Ok(status) if status.success() => Ok(()),
        Ok(status) => Err(format!("{name} failed ({status})")),
        Err(error) => Err(format!("can't run {name}: {error}")),
    }
}

fn remove(app: &Path) -> Result<(), String> {
    if !app.exists() {
        return Ok(());
    }
    fs::remove_dir_all(app).map_err(|error| format!("can't replace {}: {error}", app.display()))
}

fn bundle_id(app: &Path) -> Option<Vec<u8>> {
    let plist = app.join("Contents/Info.plist");
    let output = Command::new("/usr/bin/plutil")
        .args(["-extract", "CFBundleIdentifier", "raw"])
        .arg(plist)
        .output()
        .ok()?;
    output.status.success().then_some(output.stdout)
}
