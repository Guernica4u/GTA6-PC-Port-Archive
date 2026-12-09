//! The card-side half of the freeze report: frames presented, the last
//! title-facing call, what the title's queues hold, and what the card side
//! waits for. Composed for `victory_loader::freeze`.

use crate::queue;

/// Frames the title has presented so far.
#[must_use]
pub fn frames_presented() -> u64 {
    queue::presented()
}

/// What the frozen process's card side shows, as report lines.
#[must_use]
pub fn freeze_snapshot() -> String {
    let mut out = String::new();
    out.push_str(&format!("  frames presented: {}\n", frames_presented()));
    out.push_str(&format!("  last title call: {}", crate::lastop::last()));
    out.push_str("  title queues:\n");
    out.push_str(&queue::waiting_summary());
    out.push_str("  card side:\n");
    out.push_str(&crate::host::wait_summary());
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_last_call_names_what_was_recorded() {
        crate::lastop::note(4);
        assert!(crate::lastop::last().starts_with("Present (thread "));
        crate::lastop::note(6);
        assert!(crate::lastop::last().starts_with("Dispatch (thread "));
    }
}
