// T25 package compatibility check: parse the fixture `package-manifest.json`
// files and assert each is classified correctly against a fixed running
// package identity. Pure and local: no network, no installer.

use std::fs;
use std::path::{Path, PathBuf};

use transly_app::package_check::{
    check_package, parse_package_manifest, CurrentPackage, PackageAction,
};

use crate::scenario_registry::ScenarioDescriptor;

pub fn descriptors() -> Vec<ScenarioDescriptor> {
    vec![ScenarioDescriptor {
        id: "package-compatibility",
        description: "SemVer/arch/protocol/schema/hash classification (--fixtures tests/fixtures/packages)",
        run,
    }]
}

fn run(arguments: &[String]) -> Result<(), String> {
    let fixtures = parse_fixtures(arguments)?;
    // A fixed running identity: the fixtures are authored against it, so the
    // check exercises the comparison logic rather than the host's own arch.
    let current = CurrentPackage::development("0.1.0", "darwin", "aarch64", 1, 2);

    let mut failures = 0;
    let mut checked = 0;
    for path in fixture_files(&fixtures)? {
        let expected = expected_action(&path)?;
        let bytes = fs::read(&path).map_err(|error| format!("{}: {error}", path.display()))?;
        let candidate =
            parse_package_manifest(&bytes).map_err(|error| format!("{}: {error}", path.display()))?;
        let report = check_package(&current, &candidate, None);
        checked += 1;
        if report.action == expected {
            println!(
                "PASS {:<32} {:<12} {}",
                path.file_name().unwrap_or_default().to_string_lossy(),
                action_name(report.action),
                report.candidate_version
            );
        } else {
            failures += 1;
            eprintln!(
                "FAIL {:<32} expected {:<12} got {:<12}",
                path.file_name().unwrap_or_default().to_string_lossy(),
                action_name(expected),
                action_name(report.action)
            );
        }
    }

    if failures > 0 {
        return Err(format!("{failures}/{checked} fixtures misclassified"));
    }
    println!("package-compatibility: {checked}/{checked} fixtures classified correctly");
    Ok(())
}

fn expected_action(path: &Path) -> Result<PackageAction, String> {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| format!("bad fixture name: {}", path.display()))?;
    if name == "compatible.json" {
        Ok(PackageAction::Replace)
    } else if name == "rebuild.json" {
        Ok(PackageAction::Rebuild)
    } else if name == "downgrade.json" {
        Ok(PackageAction::Downgrade)
    } else if name.starts_with("incompatible-") && name.ends_with(".json") {
        Ok(PackageAction::Incompatible)
    } else {
        Err(format!(
            "fixture {name} has no expected action; name it compatible.json, rebuild.json, downgrade.json or incompatible-*.json"
        ))
    }
}

fn action_name(action: PackageAction) -> &'static str {
    match action {
        PackageAction::Replace => "replace",
        PackageAction::Rebuild => "rebuild",
        PackageAction::Downgrade => "downgrade",
        PackageAction::Incompatible => "incompatible",
    }
}

fn fixture_files(directory: &Path) -> Result<Vec<PathBuf>, String> {
    let mut files: Vec<PathBuf> = fs::read_dir(directory)
        .map_err(|error| format!("{}: {error}", directory.display()))?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| error.to_string())?;
    files.retain(|path| path.extension().and_then(|ext| ext.to_str()) == Some("json"));
    files.sort();
    if files.is_empty() {
        return Err(format!("no .json fixtures in {}", directory.display()));
    }
    Ok(files)
}

fn parse_fixtures(arguments: &[String]) -> Result<PathBuf, String> {
    let mut fixtures: Option<PathBuf> = None;
    let mut index = 0;
    while index < arguments.len() {
        match arguments[index].as_str() {
            "--fixtures" => {
                let value = arguments
                    .get(index + 1)
                    .ok_or("--fixtures requires a directory")?;
                fixtures = Some(PathBuf::from(value));
                index += 2;
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    fixtures.ok_or_else(|| "--fixtures <dir> is required".to_owned())
}
