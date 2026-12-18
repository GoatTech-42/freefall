//! The companion overlay's model: what the overlay window and the confirm pill
//! draw, reduced from the session's [`UiEvent`]s. Pure data, so it is tested
//! without a window; the shell sends each new snapshot to the webviews.

use freefall_client_core::ui::{CompanionState, DrawOp, UiEvent};
use serde::Serialize;

const MAX_DRAWINGS: usize = 50;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Drawing {
    pub id: u64,
    #[serde(flatten)]
    pub op: DrawOp,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ConfirmView {
    pub confirm_id: String,
    pub summary: String,
    pub countdown_s: f64,
}

/// Where the agent last acted, for the overlay's cursor. `seq` grows with
/// every action, so a second click on the same spot still shows.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PointerView {
    pub x: f64,
    pub y: f64,
    pub action: String,
    pub seq: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct OverlayModel {
    pub state: CompanionState,
    /// What the agent last said (the companion's bubble).
    pub say: Option<String>,
    pub drawings: Vec<Drawing>,
    pub confirm: Option<ConfirmView>,
    pub error: Option<String>,
    pub pointer: Option<PointerView>,
    pub display: Option<[f64; 4]>,
    /// Counts every change, so the UI can tell a new `Done` from the last one.
    pub rev: u64,
    next_id: u64,
}

impl Default for OverlayModel {
    fn default() -> Self {
        OverlayModel {
            state: CompanionState::Idle,
            say: None,
            drawings: Vec::new(),
            confirm: None,
            error: None,
            pointer: None,
            display: None,
            rev: 0,
            next_id: 1,
        }
    }
}

impl OverlayModel {
    /// A new task: the last one's drawings, bubble and error go.
    pub fn begin_task(&mut self) {
        let rev = self.rev + 1;
        *self = OverlayModel {
            state: CompanionState::Thinking,
            rev,
            ..Default::default()
        };
    }

    /// The task ended outside the brain's own events (failed, or stopped by Stop).
    pub fn end_task(&mut self, state: CompanionState, error: Option<String>) {
        self.state = state;
        self.confirm = None;
        if state != CompanionState::Done {
            self.pointer = None;
            self.drawings.clear();
        }
        if error.is_some() {
            self.error = error;
        }
        self.rev += 1;
    }

    pub fn apply(&mut self, e: &UiEvent) {
        self.rev += 1;
        let next = self.state.next(e);
        match e {
            UiEvent::Display { bounds } => self.display = Some(*bounds),
            UiEvent::Draw { op: DrawOp::Clear } => self.drawings.clear(),
            UiEvent::Draw { op } => {
                if self.drawings.len() >= MAX_DRAWINGS {
                    self.drawings.remove(0);
                }
                self.drawings.push(Drawing {
                    id: self.next_id,
                    op: op.clone(),
                });
                self.next_id += 1;
            }
            UiEvent::Say { text } => self.say = Some(text.clone()),
            UiEvent::Error { message, .. } => self.error = Some(message.clone()),
            UiEvent::Confirm {
                confirm_id,
                summary,
                countdown_s,
            } => {
                self.confirm = Some(ConfirmView {
                    confirm_id: confirm_id.clone(),
                    summary: summary.clone(),
                    countdown_s: *countdown_s,
                });
            }
            UiEvent::ConfirmClosed { confirm_id, .. } => {
                if self.confirm.as_ref().is_some_and(|c| &c.confirm_id == confirm_id) {
                    self.confirm = None;
                }
            }
            UiEvent::Stopped => {
                self.drawings.clear();
                self.confirm = None;
                self.pointer = None;
            }
            UiEvent::Pointer { x, y, action } => {
                let seq = self.pointer.as_ref().map_or(0, |p| p.seq) + 1;
                self.pointer = Some(PointerView {
                    x: *x,
                    y: *y,
                    action: action.clone(),
                    seq,
                });
            }
            UiEvent::Label { .. } | UiEvent::Task { .. } => {}
        }
        self.state = next;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn circle() -> UiEvent {
        UiEvent::Draw {
            op: DrawOp::Circle {
                x: 1.0,
                y: 2.0,
                r: 3.0,
                label: None,
            },
        }
    }

    #[test]
    fn drawings_accumulate_until_clear_and_are_capped() {
        let mut m = OverlayModel::default();
        for _ in 0..3 {
            m.apply(&circle());
        }
        assert_eq!(m.drawings.len(), 3);
        assert_eq!(m.drawings.iter().map(|d| d.id).collect::<Vec<_>>(), [1, 2, 3]);
        m.apply(&UiEvent::Draw { op: DrawOp::Clear });
        assert!(m.drawings.is_empty());
        for _ in 0..(MAX_DRAWINGS + 5) {
            m.apply(&circle());
        }
        assert_eq!(m.drawings.len(), MAX_DRAWINGS);
    }

    #[test]
    fn a_confirmation_opens_and_closes_by_id() {
        let mut m = OverlayModel::default();
        m.apply(&UiEvent::Confirm {
            confirm_id: "k".into(),
            summary: "send".into(),
            countdown_s: 5.0,
        });
        assert_eq!(m.confirm.as_ref().unwrap().summary, "send");
        m.apply(&UiEvent::ConfirmClosed {
            confirm_id: "other".into(),
            approved: false,
            reason: "timeout",
        });
        assert!(m.confirm.is_some(), "another id does not close it");
        m.apply(&UiEvent::ConfirmClosed {
            confirm_id: "k".into(),
            approved: true,
            reason: "answered",
        });
        assert!(m.confirm.is_none());
    }

    #[test]
    fn stop_clears_drawings_and_the_pill_and_pauses() {
        let mut m = OverlayModel::default();
        m.apply(&circle());
        m.apply(&UiEvent::Confirm {
            confirm_id: "k".into(),
            summary: "s".into(),
            countdown_s: 5.0,
        });
        m.apply(&UiEvent::Stopped);
        assert_eq!(m.state, CompanionState::Paused);
        assert!(m.drawings.is_empty() && m.confirm.is_none());
    }

    #[test]
    fn a_task_runs_through_the_states() {
        let mut m = OverlayModel::default();
        m.begin_task();
        assert_eq!(m.state, CompanionState::Thinking);
        m.apply(&UiEvent::Label {
            label: "Working".into(),
            detail: None,
        });
        m.apply(&UiEvent::Say { text: "on it".into() });
        assert_eq!((m.state, m.say.as_deref()), (CompanionState::Working, Some("on it")));
        m.apply(&UiEvent::Task {
            state: "done".into(),
            title: "t".into(),
        });
        assert_eq!(m.state, CompanionState::Done);
        m.begin_task();
        assert!(m.say.is_none() && m.drawings.is_empty());
        m.end_task(CompanionState::Error, Some("no brain".into()));
        assert_eq!((m.state, m.error.as_deref()), (CompanionState::Error, Some("no brain")));
    }

    #[test]
    fn done_keeps_the_drawings_so_the_user_can_look() {
        let mut m = OverlayModel::default();
        m.apply(&circle());
        m.end_task(CompanionState::Done, None);
        assert_eq!(m.drawings.len(), 1);
    }

    #[test]
    fn it_serialises_for_the_webview() {
        let mut m = OverlayModel::default();
        m.apply(&circle());
        let j = serde_json::to_value(&m).unwrap();
        assert_eq!(j["state"], "idle");
        assert_eq!(j["drawings"][0]["shape"], "circle");
        assert_eq!(j["drawings"][0]["id"], 1);
    }

    #[test]
    fn the_pointer_follows_each_action_and_goes_on_stop() {
        let mut m = OverlayModel::default();
        let act = |x: f64, action: &str| UiEvent::Pointer {
            x,
            y: 20.0,
            action: action.into(),
        };
        m.apply(&act(10.0, "click"));
        m.apply(&act(10.0, "click"));
        let p = m.pointer.clone().unwrap();
        assert_eq!((p.x, p.y, p.action.as_str(), p.seq), (10.0, 20.0, "click", 2));
        m.apply(&UiEvent::Stopped);
        assert!(m.pointer.is_none());
        m.apply(&act(5.0, "move"));
        m.begin_task();
        assert!(m.pointer.is_none(), "a new task starts without the old pointer");
    }
}
