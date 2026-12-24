//! The row **Path tracing**, the run's choice of it, and what it switches off.

/// The developer aid: `1` asks for path tracing whatever the row says (a build with the aids).
pub(crate) const AID: &str = "NVF_PLAY_DEBUG_PATH_TRACING";

pub(crate) fn aid_asks() -> bool {
    crate::dev_aids::var(AID).is_some_and(|v| v.trim() == "1")
}
