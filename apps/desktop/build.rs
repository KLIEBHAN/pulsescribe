use std::cmp::Reverse;
use std::env;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

const MAX_BUNDLED_RELEASES: usize = 15;

fn parse_release_filename(file_name: &str) -> Option<((u64, u64, u64), String)> {
    let stem = file_name.strip_prefix('v')?.strip_suffix(".md")?;
    let mut parts = stem.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next()?.parse::<u64>().ok()?;
    let patch = parts.next()?.parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some(((major, minor, patch), stem.to_owned()))
}

fn generate_bundled_release_notes() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let releases_dir = manifest_dir.join("../../docs/releases");
    println!("cargo:rerun-if-changed={}", releases_dir.display());

    let mut entries: Vec<((u64, u64, u64), String, String)> = Vec::new();
    if let Ok(read_dir) = fs::read_dir(&releases_dir) {
        for entry in read_dir.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let Some(file_name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if let Some((semver, version)) = parse_release_filename(file_name) {
                entries.push((semver, version, file_name.to_owned()));
            }
        }
    }

    entries.sort_by_key(|(semver, _, _)| Reverse(*semver));
    entries.truncate(MAX_BUNDLED_RELEASES);

    let mut code = String::from("pub const BUNDLED_RELEASE_NOTES: &[(&str, &str)] = &[\n");
    for (_, version, file_name) in &entries {
        let file_path = releases_dir.join(file_name);
        println!("cargo:rerun-if-changed={}", file_path.display());
        let _ = writeln!(
            code,
            "    (\"{version}\", include_str!(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/../../docs/releases/{file_name}\"))),"
        );
    }
    code.push_str("];\n");

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let dest = Path::new(&out_dir).join("bundled_release_notes.rs");
    fs::write(&dest, code).expect("write bundled_release_notes.rs");
}

fn main() {
    generate_bundled_release_notes();
    tauri_build::build();
}
