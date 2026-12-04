use std::env;
use std::fs;
use std::path::PathBuf;

#[path = "src/scenario_manifest.rs"]
mod scenario_manifest;

fn main() {
    println!("cargo:rerun-if-changed=src");
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let scenario_dir = manifest_dir.join("src").join("scenarios");

    let modules = scenario_manifest::module_names(&scenario_dir)
        .unwrap_or_else(|error| panic!("scenario discovery failed: {error}"));
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    fs::write(
        out_dir.join("scenarios_generated.rs"),
        scenario_manifest::generated_source(&modules),
    )
    .expect("writing scenarios_generated.rs");
}
