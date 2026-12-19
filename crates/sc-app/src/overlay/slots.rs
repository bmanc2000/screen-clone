//! Matching overlay windows to captured monitors.
//!
//! Each captured frame gets one overlay window, opened with `with_monitor(i)` on the UI toolkit's
//! monitor `i`, where `i` is the frame's enumeration index from the capture backend. Both lists
//! come from `EnumDisplayMonitors`, so they normally agree, but the window's measured bounds are
//! the truth: a window is re-matched to whichever captured monitor it actually covers, and closed
//! if it covers none. No two windows ever show the same frame.

use sc_capture::PxRect;

/// Allowed difference, in pixels, between a window's measured and expected monitor bounds
/// (points-to-pixels rounding at fractional scales).
pub const TOLERANCE: u32 = 2;

/// Frames a window may take to land on its monitor before it is closed.
pub const MAX_WAIT_FRAMES: u32 = 90;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlotState {
    /// Waiting for the window to report bounds that match a frame.
    Pending { waited: u32 },
    /// Verified: the window covers `Slot::frame`'s monitor.
    Showing,
    /// Matched no free frame; the window is not shown any more.
    Closed,
}

/// One overlay window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Slot {
    /// The toolkit monitor index the window was opened on.
    pub monitor_index: usize,
    /// The snapshot frame the window shows.
    pub frame: usize,
    pub state: SlotState,
}

impl Slot {
    pub fn is_showing(&self) -> bool {
        self.state == SlotState::Showing
    }
}

/// One slot per frame; `monitor_indices[i]` is frame `i`'s enumeration index.
pub fn initial_slots(monitor_indices: impl IntoIterator<Item = usize>) -> Vec<Slot> {
    monitor_indices
        .into_iter()
        .enumerate()
        .map(|(frame, monitor_index)| Slot {
            monitor_index,
            frame,
            state: SlotState::Pending { waited: 0 },
        })
        .collect()
}

/// The frame a window measured at `measured` should show: `preferred` if it matches and no other
/// window shows it, else any other unclaimed frame that matches, else `None`.
pub fn match_frame(
    measured: &PxRect,
    preferred: usize,
    frames: &[PxRect],
    claimed: &[usize],
) -> Option<usize> {
    let free_match = |j: usize| !claimed.contains(&j) && frames[j].approx_eq(measured, TOLERANCE);
    if preferred < frames.len() && free_match(preferred) {
        return Some(preferred);
    }
    (0..frames.len()).find(|&j| free_match(j))
}

/// Advances `slots[slot]` given the window's measured bounds this frame (`None` while unknown).
/// Returns the new state.
pub fn verify(
    slots: &mut [Slot],
    slot: usize,
    measured: Option<PxRect>,
    frames: &[PxRect],
) -> SlotState {
    let SlotState::Pending { waited } = slots[slot].state else {
        return slots[slot].state;
    };
    let claimed: Vec<usize> = slots
        .iter()
        .enumerate()
        .filter(|(i, s)| *i != slot && s.is_showing())
        .map(|(_, s)| s.frame)
        .collect();
    let s = &mut slots[slot];
    if let Some(j) = measured.and_then(|m| match_frame(&m, s.frame, frames, &claimed)) {
        s.frame = j;
        s.state = SlotState::Showing;
    } else if waited + 1 >= MAX_WAIT_FRAMES {
        s.state = SlotState::Closed;
    } else {
        s.state = SlotState::Pending { waited: waited + 1 };
    }
    s.state
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frames() -> Vec<PxRect> {
        vec![
            PxRect::new(0, 0, 1920, 1080),
            PxRect::new(-2560, 0, 2560, 1440),
            PxRect::new(1920, -300, 1080, 1920),
        ]
    }

    #[test]
    fn matching_window_keeps_its_frame() {
        let f = frames();
        let mut slots = initial_slots([0, 1, 2]);
        let m = PxRect::new(-2559, 1, 2559, 1439); // rounding noise
        assert_eq!(verify(&mut slots, 1, Some(m), &f), SlotState::Showing);
        assert_eq!(slots[1].frame, 1);
    }

    #[test]
    fn swapped_enumeration_is_rematched_by_position() {
        let f = frames();
        let mut slots = initial_slots([0, 1, 2]);
        // Window 0 actually landed on the monitor captured as frame 2, and vice versa.
        verify(&mut slots, 0, Some(f[2]), &f);
        verify(&mut slots, 2, Some(f[0]), &f);
        assert_eq!((slots[0].frame, slots[2].frame), (2, 0));
        assert!(slots[0].is_showing() && slots[2].is_showing());
    }

    #[test]
    fn a_frame_is_never_shown_twice() {
        let f = frames();
        let mut slots = initial_slots([0, 1, 2]);
        verify(&mut slots, 0, Some(f[0]), &f);
        // Window 1 also reports frame 0's bounds: it must not take it.
        assert!(matches!(
            verify(&mut slots, 1, Some(f[0]), &f),
            SlotState::Pending { .. }
        ));
        assert_eq!(match_frame(&f[0], 1, &f, &[0]), None);
    }

    #[test]
    fn skipped_monitor_keeps_enumeration_indices() {
        // Monitor 1 failed to capture: frames are toolkit monitors 0 and 2.
        let f = vec![frames()[0], frames()[2]];
        let mut slots = initial_slots([0, 2]);
        assert_eq!(
            slots[1].monitor_index, 2,
            "opens on the right toolkit monitor"
        );
        verify(&mut slots, 1, Some(f[1]), &f);
        assert_eq!(slots[1].frame, 1);
        assert!(slots[1].is_showing());
    }

    #[test]
    fn window_on_no_captured_monitor_is_closed_after_waiting() {
        let f = frames();
        let mut slots = initial_slots([0]);
        let stray = PxRect::new(5000, 5000, 800, 600);
        for _ in 0..MAX_WAIT_FRAMES - 1 {
            assert!(matches!(
                verify(&mut slots, 0, Some(stray), &f),
                SlotState::Pending { .. }
            ));
        }
        assert_eq!(verify(&mut slots, 0, None, &f), SlotState::Closed);
        assert_eq!(
            verify(&mut slots, 0, Some(f[0]), &f),
            SlotState::Closed,
            "closed is final"
        );
    }
}
