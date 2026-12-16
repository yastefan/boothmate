use std::sync::OnceLock;
use std::time::Instant;

use crate::link::proto::timing::HostTime;

static ANCHOR: OnceLock<Instant> = OnceLock::new();

/// Current monotonic host time with an arbitrary process-local epoch.
///
/// Host timestamps are meaningful only to this node. The measurement
/// exchange may echo them verbatim, but another node never interprets them in
/// its own clock frame.
pub fn host_now() -> HostTime {
    HostTime::from_micros(ANCHOR.get_or_init(Instant::now).elapsed().as_micros() as i64)
}

/// The `Instant` of a host time (Boothmate: to sleep until a Link beat).
pub fn instant_at(t: HostTime) -> Instant {
    let anchor = *ANCHOR.get_or_init(Instant::now);
    let us = t.micros();
    if us >= 0 {
        anchor + std::time::Duration::from_micros(us as u64)
    } else {
        anchor
    }
}
