#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // The same executable is the llama-server guard (macOS). This branch runs
    // before Tauri, the single-instance lock and the database, so a guard
    // process can never open a second window or touch the store.
    if transly_runtime::llm::is_guard_invocation(std::env::args_os().skip(1)) {
        transly_runtime::llm::run();
    }
    transly_app::run();
}
