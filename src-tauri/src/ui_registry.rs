//! Fixed WebView command registry, generated at build check time.

include!("ui_registry_generated.rs");

/// True only for a name in the frozen generated table.
pub(crate) fn is_registered(name: &str) -> bool {
    COMMANDS.iter().any(|command| command.name == name)
}

/// Command names in table order, for diagnostics and the WebView self-check.
pub fn names() -> Vec<&'static str> {
    COMMANDS.iter().map(|command| command.name).collect()
}

/// Feature mount ids in table order, for diagnostics and the WebView self-check.
pub fn mounts() -> Vec<&'static str> {
    MOUNTS.to_vec()
}
