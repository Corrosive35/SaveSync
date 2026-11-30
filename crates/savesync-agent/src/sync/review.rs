use std::collections::{BTreeSet, HashMap};

use savesync_core::api::SnapshotSummary;
use savesync_core::{SnapshotId, SnapshotReason};

/// L'autre partie : la version la plus récente qui ne mène pas à la tête, hors copies « avant restauration ».
pub fn other_side<'s>(head: &SnapshotSummary, snapshots: &'s [SnapshotSummary]) -> Option<&'s SnapshotSummary> {
    let by_id: HashMap<SnapshotId, &SnapshotSummary> = snapshots.iter().map(|s| (s.id, s)).collect();
    let mut ancestry = BTreeSet::from([head.id]);
    let mut parent = head.parent;
    while let Some(id) = parent {
        if !ancestry.insert(id) {
            break;
        }
        parent = by_id.get(&id).and_then(|s| s.parent);
    }
    snapshots
        .iter()
        .filter(|s| !ancestry.contains(&s.id))
        .filter(|s| {
            matches!(
                s.reason,
                SnapshotReason::Auto | SnapshotReason::Manual | SnapshotReason::Conflict
            )
        })
        .max_by_key(|s| s.seq)
}
