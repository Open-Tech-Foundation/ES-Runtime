//! Writes the compact form of the prelude and the `runtime:` modules, which is
//! what the crate embeds (DECISIONS.md D306).

#[path = "build/js_source.rs"]
mod js_source;

use std::path::{Path, PathBuf};
use std::{env, fs, io};

fn main() -> io::Result<()> {
    println!("cargo:rerun-if-changed=build");
    let out = PathBuf::from(env::var_os("OUT_DIR").ok_or(io::ErrorKind::NotFound)?).join("js");
    for directory in ["prelude", "runtime_modules"] {
        let from = Path::new("src").join(directory);
        println!("cargo:rerun-if-changed={}", from.display());
        let to = out.join(directory);
        fs::create_dir_all(&to)?;
        for entry in fs::read_dir(&from)? {
            let path = entry?.path();
            let Some(name) = path
                .file_name()
                .filter(|_| path.extension().is_some_and(|e| e == "js"))
            else {
                continue;
            };
            let compact = js_source::compact(&fs::read_to_string(&path)?)
                .map_err(|error| io::Error::other(format!("{}: {error}", path.display())))?;
            fs::write(to.join(name), compact)?;
        }
    }
    Ok(())
}
