//! T22 window capability grants (F2).
//!
//! The floating-ball WebView calls `getCurrentWindow().startDragging()`, which
//! is the `plugin:window|start_dragging` permission. This test proves the
//! capability sources `tauri-build` compiles into the runtime ACL: the ball
//! window is granted exactly that command and nothing broader, while the
//! launcher keeps the default core set.

use std::path::PathBuf;

use serde_json::Value;

fn capabilities_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("capabilities")
}

fn capabilities() -> Vec<(String, Value)> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(capabilities_dir()).expect("capabilities dir") {
        let path = entry.expect("entry").path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
            continue;
        }
        let text = std::fs::read_to_string(&path).expect("capability json");
        let value: Value = serde_json::from_str(&text).expect("capability parses");
        let identifier = value["identifier"].as_str().expect("identifier").to_owned();
        found.push((identifier, value));
    }
    found
}

fn windows(value: &Value) -> Vec<String> {
    value["windows"]
        .as_array()
        .expect("windows")
        .iter()
        .map(|window| window.as_str().expect("window label").to_owned())
        .collect()
}

fn permissions(value: &Value) -> Vec<String> {
    value["permissions"]
        .as_array()
        .expect("permissions")
        .iter()
        .map(|permission| permission.as_str().expect("permission").to_owned())
        .collect()
}

#[test]
fn the_ball_window_is_granted_start_dragging_and_nothing_broader() {
    let ball = capabilities()
        .into_iter()
        .find(|(_, value)| windows(value).contains(&"floating-ball".to_owned()))
        .expect("a capability covers the floating-ball window");

    let perms = permissions(&ball.1);
    assert!(
        perms.contains(&"core:window:allow-start-dragging".to_owned()),
        "the ball window can start a native drag"
    );
    // The drag is the only core command the ball WebView needs; granting the
    // whole default set would expose shell/path/http surfaces to a tiny window.
    for over_grant in ["core:default", "core:window:default", "core:path:default", "core:menu:default"] {
        assert!(
            !perms.contains(&over_grant.to_owned()),
            "the ball window must not receive {over_grant}"
        );
    }
}

#[test]
fn the_launcher_keeps_the_default_core_set() {
    let launcher = capabilities()
        .into_iter()
        .find(|(_, value)| windows(value).contains(&"launcher".to_owned()))
        .expect("a capability covers the launcher window");
    assert!(permissions(&launcher.1).contains(&"core:default".to_owned()));
}

#[test]
fn the_ball_capability_grants_the_plugin_window_command_not_a_custom_invoke() {
    // The ball drag is the core plugin command `plugin:window|start_dragging`.
    // `desktop_show_launcher` and `desktop_save_ball_position` are app commands
    // registered in the invoke handler, so they need no capability entry: this
    // assert guards that the grant does not silently depend on a custom route.
    let ball = capabilities()
        .into_iter()
        .find(|(_, value)| windows(value).contains(&"floating-ball".to_owned()))
        .expect("ball capability");
    assert_eq!(
        permissions(&ball.1),
        vec!["core:window:allow-start-dragging".to_owned()],
        "the ball capability is exactly the drag permission"
    );
}
