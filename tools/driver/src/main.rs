mod scenario_registry;

#[cfg(test)]
mod scenario_manifest;

use std::process::ExitCode;

const USAGE: &str = "usage: transly-driver list\n       transly-driver scenario <id> [args...]";

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    match arguments.split_first() {
        Some((command, rest)) if command == "list" && rest.is_empty() => list(),
        Some((command, rest)) if command == "scenario" => run(rest),
        _ => usage(),
    }
}

fn usage() -> ExitCode {
    eprintln!("{USAGE}");
    ExitCode::from(2)
}

fn list() -> ExitCode {
    match scenario_registry::discover() {
        Ok(registry) => {
            for descriptor in registry.descriptors() {
                println!("{}\t{}", descriptor.id, descriptor.description);
            }
            ExitCode::SUCCESS
        }
        Err(error) => report(&error.to_string()),
    }
}

fn run(arguments: &[String]) -> ExitCode {
    let Some((id, parameters)) = arguments.split_first() else {
        return usage();
    };
    let registry = match scenario_registry::discover() {
        Ok(registry) => registry,
        Err(error) => return report(&error.to_string()),
    };
    let Some(scenario) = registry.find(id) else {
        return report(&format!("unknown scenario: {id}"));
    };
    match (scenario.run)(parameters) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => report(&format!("scenario {id} failed: {error}")),
    }
}

fn report(message: &str) -> ExitCode {
    eprintln!("transly-driver: {message}");
    ExitCode::FAILURE
}
