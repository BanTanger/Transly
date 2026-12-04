#![forbid(unsafe_code)]

pub mod file_grants;

pub fn run() {
    tauri::Builder::default()
        .run(tauri::generate_context!())
        .expect("Transly failed to start");
}
