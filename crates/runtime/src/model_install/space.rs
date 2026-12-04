//! Disk reservation for installs (`design/16` §4).
//!
//! The rule is `尚未落盘的成员字节 + max(成员总字节×10%, 512MiB)`, plus the
//! reservations of every other active operation. A reservation is charged when
//! an operation starts, shrinks as bytes land, and stays in place for a paused
//! or failed operation so two installs cannot overwrite each other's headroom.
//!
//! `DISK_FULL` pauses the operation; nothing here ever deletes user files.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use uuid::Uuid;

use super::error::ModelError;

/// The margin is never below 512 MiB.
pub const MIN_FREE_MARGIN: u64 = 512 * 1024 * 1024;

/// Free space source. Production reads the filesystem; tests may inject a fixed
/// probe to exercise the arithmetic without writing a disk full of files.
pub trait FreeSpaceProbe: Send + Sync {
    fn available(&self, root: &Path) -> Result<u64, ModelError>;
}

#[derive(Debug, Default)]
pub struct SystemSpace;

impl FreeSpaceProbe for SystemSpace {
    fn available(&self, root: &Path) -> Result<u64, ModelError> {
        fs2::available_space(root).map_err(|source| ModelError::denied(root, source))
    }
}

/// Extra bytes held back on top of what is still missing.
pub fn margin(total_bytes: u64) -> u64 {
    (total_bytes / 10).max(MIN_FREE_MARGIN)
}

/// Bytes that must remain free for one operation.
pub fn required_free(remaining_bytes: u64, total_bytes: u64) -> u64 {
    remaining_bytes.saturating_add(margin(total_bytes))
}

/// What `models_plan` reports before anything is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpacePlan {
    pub total_bytes: u64,
    pub already_present_bytes: u64,
    pub remaining_bytes: u64,
    pub required_free_bytes: u64,
    pub available_bytes: u64,
}

#[derive(Debug, Clone, Copy)]
struct Reservation {
    total_bytes: u64,
    required: u64,
}

/// Reservation ledger shared by every operation in this process. The root can
/// move after a verified `models_migrate_root`.
pub struct SpaceLedger {
    root: Mutex<PathBuf>,
    probe: Arc<dyn FreeSpaceProbe>,
    reservations: Mutex<BTreeMap<Uuid, Reservation>>,
}

impl SpaceLedger {
    pub fn new(root: PathBuf, probe: Arc<dyn FreeSpaceProbe>) -> Self {
        Self {
            root: Mutex::new(root),
            probe,
            reservations: Mutex::new(BTreeMap::new()),
        }
    }

    pub fn root(&self) -> PathBuf {
        self.root
            .lock()
            .map(|root| root.clone())
            .unwrap_or_default()
    }

    pub(crate) fn set_root(&self, root: PathBuf) {
        if let Ok(mut current) = self.root.lock() {
            *current = root;
        }
    }

    /// Sum of every other operation's current reservation.
    fn outstanding_except(&self, operation_id: Option<Uuid>) -> u64 {
        self.reservations
            .lock()
            .map(|reservations| {
                reservations
                    .iter()
                    .filter(|(id, _)| Some(**id) != operation_id)
                    .map(|(_, reservation)| reservation.required)
                    .sum()
            })
            .unwrap_or(0)
    }

    /// `models_plan`: what the entry needs before a download starts. It reports
    /// the numbers even when the disk is too small; only `reserve` refuses.
    pub fn plan(
        &self,
        total_bytes: u64,
        already_present_bytes: u64,
    ) -> Result<SpacePlan, ModelError> {
        let remaining = total_bytes.saturating_sub(already_present_bytes);
        let required = required_free(remaining, total_bytes);
        let available = self.probe.available(&self.root())?;
        let others = self.outstanding_except(None);
        Ok(SpacePlan {
            total_bytes,
            already_present_bytes,
            remaining_bytes: remaining,
            required_free_bytes: required.saturating_add(others),
            available_bytes: available,
        })
    }

    /// Charge an operation before its first byte is written.
    pub fn reserve(
        &self,
        operation_id: Uuid,
        total_bytes: u64,
        already_present_bytes: u64,
    ) -> Result<SpacePlan, ModelError> {
        let remaining = total_bytes.saturating_sub(already_present_bytes);
        let required = required_free(remaining, total_bytes);
        let others = self.outstanding_except(Some(operation_id));
        let available = self.probe.available(&self.root())?;
        if available < required.saturating_add(others) {
            return Err(ModelError::DiskFull {
                required: required.saturating_add(others),
                available,
            });
        }
        let mut reservations = self
            .reservations
            .lock()
            .map_err(|_| ModelError::Worker("space ledger poisoned".into()))?;
        reservations.insert(
            operation_id,
            Reservation {
                total_bytes,
                required,
            },
        );
        Ok(SpacePlan {
            total_bytes,
            already_present_bytes,
            remaining_bytes: remaining,
            required_free_bytes: required.saturating_add(others),
            available_bytes: available,
        })
    }

    /// Re-checks headroom while the operation runs. Progress is measured in
    /// bytes that already landed on disk, so the remaining need shrinks with
    /// them.
    pub fn update(&self, operation_id: Uuid, already_present_bytes: u64) -> Result<(), ModelError> {
        let total_bytes = {
            let reservations = self
                .reservations
                .lock()
                .map_err(|_| ModelError::Worker("space ledger poisoned".into()))?;
            reservations
                .get(&operation_id)
                .map(|reservation| reservation.total_bytes)
                .unwrap_or(0)
        };
        if total_bytes == 0 {
            return Ok(());
        }
        let remaining = total_bytes.saturating_sub(already_present_bytes);
        let required = required_free(remaining, total_bytes);
        let available = self.probe.available(&self.root())?;
        let mut reservations = self
            .reservations
            .lock()
            .map_err(|_| ModelError::Worker("space ledger poisoned".into()))?;
        if let Some(reservation) = reservations.get_mut(&operation_id) {
            reservation.required = required;
        }
        if available < required {
            return Err(ModelError::DiskFull {
                required,
                available,
            });
        }
        Ok(())
    }

    /// Drop the charge when an operation completes or is explicitly cleared.
    pub fn release(&self, operation_id: Uuid) {
        if let Ok(mut reservations) = self.reservations.lock() {
            reservations.remove(&operation_id);
        }
    }

    pub fn is_reserved(&self, operation_id: Uuid) -> bool {
        self.reservations
            .lock()
            .map(|reservations| reservations.contains_key(&operation_id))
            .unwrap_or(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use uuid::Uuid;

    struct Fixed(u64);

    impl FreeSpaceProbe for Fixed {
        fn available(&self, _root: &Path) -> Result<u64, ModelError> {
            Ok(self.0)
        }
    }

    #[test]
    fn margin_is_ten_percent_or_512_mib() {
        assert_eq!(margin(0), MIN_FREE_MARGIN);
        assert_eq!(margin(4 * 1024 * 1024 * 1024), MIN_FREE_MARGIN);
        assert_eq!(margin(20 * 1024 * 1024 * 1024), 2 * 1024 * 1024 * 1024);
        assert_eq!(
            required_free(1_000, 20 * 1024 * 1024 * 1024),
            1_000 + 2 * 1024 * 1024 * 1024
        );
    }

    #[test]
    fn competing_reservations_are_counted() {
        let ledger = SpaceLedger::new(
            PathBuf::from("/tmp"),
            Arc::new(Fixed(MIN_FREE_MARGIN + 10)),
        );
        let first = Uuid::now_v7();
        let second = Uuid::now_v7();
        ledger
            .reserve(first, 1, 0)
            .expect("first reservation fits");
        let error = ledger
            .reserve(second, 1, 0)
            .expect_err("second reservation must not fit");
        match error {
            ModelError::DiskFull { .. } => {}
            other => panic!("expected DiskFull, got {other:?}"),
        }
        ledger.release(first);
        ledger
            .reserve(second, 1, 0)
            .expect("second reservation fits after release");
    }

    #[test]
    fn shrinking_remaining_keeps_the_reservation_valid() {
        let ledger = SpaceLedger::new(
            PathBuf::from("/tmp"),
            Arc::new(Fixed(MIN_FREE_MARGIN + 2_000)),
        );
        let id = Uuid::now_v7();
        ledger.reserve(id, 1_000, 0).expect("reservation fits");
        ledger.update(id, 500).expect("halfway fits");
        assert!(ledger.is_reserved(id));
        ledger.release(id);
        assert!(!ledger.is_reserved(id));
    }
}
