//! Who may read, comment on and edit which docs: workspace roles, private
//! pages, guests' shared pages, and restricted pages' lists of people and
//! groups.

use uuid::Uuid;

use crate::AppState;

/// Something changed who may open what in `workspace` (groups, restricted
/// pages' lists): open connections check again.
pub fn changed(state: &AppState, workspace: Uuid) {
    crate::guests::access_changed(state, workspace);
}
