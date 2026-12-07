//! Global shortcut registration with a transactional bind.
//!
//! A new binding is registered before the old one is released: a conflict
//! reports `HotkeyConflict` and keeps the current binding untouched, so a
//! half-applied state never exists. Disabling an action (`None`) just releases
//! the current binding. OS-reserved combinations are never registered.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use transly_core::Accelerator;

use crate::CaptureError;

/// Carbon key-code mapping used by the macOS platform; compiled there and in
/// tests so the whole table is exercised on any host.
#[cfg(any(target_os = "macos", test))]
pub(crate) mod keymap;

/// The four product shortcuts. One binding per action; `None` means disabled.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShortcutAction {
    Launcher,
    Selection,
    Screenshot,
    Speech,
}

/// The registry of the bindings currently registered with the OS.
#[derive(Clone, Debug, Default)]
pub struct ShortcutRegistry {
    bindings: BTreeMap<ShortcutAction, Option<Accelerator>>,
}

impl ShortcutRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// The binding currently registered for an action, if any.
    pub fn binding(&self, action: ShortcutAction) -> Option<&Accelerator> {
        self.bindings.get(&action).and_then(Option::as_ref)
    }

    /// A snapshot of every action's current binding, for the state command.
    pub fn snapshot(&self) -> BTreeMap<ShortcutAction, Option<Accelerator>> {
        [
            ShortcutAction::Launcher,
            ShortcutAction::Selection,
            ShortcutAction::Screenshot,
            ShortcutAction::Speech,
        ]
        .into_iter()
        .map(|action| (action, self.binding(action).cloned()))
        .collect()
    }

    /// Transactionally (re)bind an action.
    ///
    /// - `None` disables the action, releasing its current binding.
    /// - The same binding as current is a no-op.
    /// - A new binding is registered first; only on success is the old binding
    ///   released and the new one recorded. A conflict returns
    ///   [`CaptureError::HotkeyConflict`] and leaves the old binding in place.
    pub fn bind<P: ShortcutPlatform + ?Sized>(
        &mut self,
        platform: &P,
        action: ShortcutAction,
        binding: Option<Accelerator>,
    ) -> Result<(), CaptureError> {
        let current = self.bindings.get(&action).cloned().flatten();
        if binding == current {
            return Ok(());
        }

        if let Some(binding) = &binding {
            if is_reserved(binding) {
                return Err(CaptureError::HotkeyConflict);
            }
            // Same-app overlap: one accelerator may only ever belong to one
            // action (design §4). A second action claiming an already-bound
            // accelerator is a conflict and leaves every binding unchanged.
            if self.bindings.iter().any(|(&other_action, other_binding)| {
                other_action != action && other_binding.as_ref() == Some(binding)
            }) {
                return Err(CaptureError::HotkeyConflict);
            }
            // Register the new binding first; a conflict keeps the old one.
            platform.register(action, binding)?;
            if let Some(old) = &current {
                platform.unregister(action, old);
            }
        } else if let Some(old) = &current {
            platform.unregister(action, old);
        }

        self.bindings.insert(action, binding);
        Ok(())
    }
}

/// OS-reserved or self-conflicting combinations that are never registered.
fn is_reserved(binding: &Accelerator) -> bool {
    let text = binding.as_str();
    // Never claim the OS quit / task-switch combos; the design keeps only two
    // global entries and forbids media keys, but these guards are structural.
    // Both macOS (`Cmd+Q`) and the cross-platform spelling are reserved.
    text.eq_ignore_ascii_case("CmdOrCtrl+Q")
        || text.eq_ignore_ascii_case("Cmd+Q")
        || text.eq_ignore_ascii_case("Command+Q")
        || text.eq_ignore_ascii_case("CmdOrCtrl+Alt+Esc")
        || text.eq_ignore_ascii_case("Alt+F4")
        || text.eq_ignore_ascii_case("CmdOrCtrl+Tab")
}

/// The OS shortcut surface the registry drives.
pub trait ShortcutPlatform: Send + Sync {
    /// Register a global shortcut; a conflict returns `CaptureError::HotkeyConflict`.
    fn register(&self, action: ShortcutAction, binding: &Accelerator) -> Result<(), CaptureError>;
    /// Release a previously registered shortcut.
    fn unregister(&self, action: ShortcutAction, binding: &Accelerator);
}

/// Live OS registrations keyed by action **and** binding.
///
/// [`ShortcutRegistry::bind`] registers the new binding before it releases the
/// old one. A platform that keyed its ref map by action alone would overwrite
/// the old ref on `register`, then delete the *new* ref on `unregister`,
/// leaking the old hotkey and leaving the new one dead. Keying by the pair
/// makes `take(action, old_binding)` release exactly the old registration.
#[cfg(any(target_os = "macos", test))]
#[derive(Debug, Default)]
pub(crate) struct RegisteredHotkeys {
    refs: BTreeMap<(ShortcutAction, Accelerator), usize>,
}

#[cfg(any(target_os = "macos", test))]
impl RegisteredHotkeys {
    pub(crate) fn insert(
        &mut self,
        action: ShortcutAction,
        binding: &Accelerator,
        reference: usize,
    ) {
        self.refs.insert((action, binding.clone()), reference);
    }

    pub(crate) fn take(&mut self, action: ShortcutAction, binding: &Accelerator) -> Option<usize> {
        self.refs.remove(&(action, binding.clone()))
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.refs.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn accelerator(text: &str) -> Accelerator {
        Accelerator::try_from(text).expect("accelerator")
    }

    #[test]
    fn rebind_releases_the_old_registration_and_keeps_the_new_one() {
        let mut refs = RegisteredHotkeys::default();
        let old = accelerator("CmdOrCtrl+Shift+Y");
        let new = accelerator("CmdOrCtrl+Shift+U");

        // The registry registers first, then releases the old binding.
        refs.insert(ShortcutAction::Selection, &old, 1);
        refs.insert(ShortcutAction::Selection, &new, 2);

        // Releasing the old binding must return the old ref, not the new one.
        assert_eq!(refs.take(ShortcutAction::Selection, &old), Some(1));
        assert_eq!(refs.take(ShortcutAction::Selection, &new), Some(2));
        assert_eq!(refs.len(), 0);
    }

    #[test]
    fn releasing_an_unrelated_binding_leaves_the_live_one() {
        let mut refs = RegisteredHotkeys::default();
        let live = accelerator("CmdOrCtrl+Shift+Y");
        refs.insert(ShortcutAction::Launcher, &live, 7);

        assert_eq!(
            refs.take(ShortcutAction::Launcher, &accelerator("CmdOrCtrl+Shift+U")),
            None
        );
        assert_eq!(
            refs.take(ShortcutAction::Screenshot, &live),
            None,
            "another action must not release this ref"
        );
        assert_eq!(refs.len(), 1);
    }
}
