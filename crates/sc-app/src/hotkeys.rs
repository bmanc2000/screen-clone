//! Global hotkey bindings. Print Screen takeover comes later; see `docs/PLAN.md` M5.

use global_hotkey::hotkey::{Code, HotKey, Modifiers};

/// Something a global hotkey can trigger.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Action {
    Capture,
    RepeatLastRegion,
    CaptureActiveWindow,
    OpenLibrary,
}

impl Action {
    pub const ALL: [Action; 4] = [
        Action::Capture,
        Action::RepeatLastRegion,
        Action::CaptureActiveWindow,
        Action::OpenLibrary,
    ];

    /// The default chord for this action: Ctrl+Shift+Alt plus a letter.
    pub fn default_hotkey(self) -> HotKey {
        let code = match self {
            Action::Capture => Code::KeyS,
            Action::RepeatLastRegion => Code::KeyR,
            Action::CaptureActiveWindow => Code::KeyW,
            Action::OpenLibrary => Code::KeyL,
        };
        HotKey::new(
            Some(Modifiers::CONTROL | Modifiers::SHIFT | Modifiers::ALT),
            code,
        )
    }

    /// The action whose default hotkey has this id, if any.
    pub fn from_hotkey_id(id: u32) -> Option<Action> {
        Action::ALL
            .into_iter()
            .find(|a| a.default_hotkey().id() == id)
    }

    pub fn label(self) -> &'static str {
        match self {
            Action::Capture => "Capture",
            Action::RepeatLastRegion => "Repeat last region",
            Action::CaptureActiveWindow => "Capture active window",
            Action::OpenLibrary => "Open library",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn default_hotkeys_are_distinct() {
        let ids: HashSet<u32> = Action::ALL
            .iter()
            .map(|a| a.default_hotkey().id())
            .collect();
        assert_eq!(ids.len(), Action::ALL.len());
    }

    #[test]
    fn ids_map_back_to_actions() {
        for a in Action::ALL {
            assert_eq!(Action::from_hotkey_id(a.default_hotkey().id()), Some(a));
        }
        assert_eq!(Action::from_hotkey_id(0), None);
    }

    #[test]
    fn capture_is_ctrl_shift_alt_s() {
        let expected = HotKey::new(
            Some(Modifiers::CONTROL | Modifiers::SHIFT | Modifiers::ALT),
            Code::KeyS,
        );
        assert_eq!(Action::Capture.default_hotkey(), expected);
    }
}
