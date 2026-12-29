//! The live assistant turns, by id: what `api.py`'s `CHAT_TURNS` and its `/chat/pause`,
//! `/chat/resume` and `/chat/cancel` routes do for a turn that runs in Rust.
//!
//! A turn registers its [`Control`] under its id when it starts ([`begin_turn`]) and leaves the
//! registry when its [`LiveTurn`] is dropped, however the turn ended. The pause, play and stop
//! buttons reach the turn through [`control_turn`], which is what the native app calls where
//! the web app posts to the sidecar. Pause and resume report the new state to the turn's
//! listener as `quill://chat-control` events, the payloads `ChatTurn._control_event` emitted;
//! cancel ends the turn without one (`GenerationControl.cancel(notify=False)`), because the
//! turn reports its own end.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, MutexGuard};

use serde_json::{json, Value};

use crate::writing::Control;

/// The channel a control event goes to (`chat::stream_chat`'s `control` mapping).
pub const CONTROL_CHANNEL: &str = "quill://chat-control";

static TURNS: LazyLock<Mutex<HashMap<String, Control>>> = LazyLock::new(Mutex::default);

fn turns() -> MutexGuard<'static, HashMap<String, Control>> {
    TURNS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// A registered turn. Dropping it takes the turn out of the registry.
pub struct LiveTurn {
    id: String,
    control: Control,
}

impl LiveTurn {
    /// The turn's gate, which every long task checks.
    pub fn control(&self) -> &Control {
        &self.control
    }

    /// A handle on a run that is already registered, which does not unregister it when dropped.
    #[cfg(test)]
    pub(super) fn attach(control: Control) -> Self {
        Self {
            id: String::new(),
            control,
        }
    }
}

impl Drop for LiveTurn {
    fn drop(&mut self) {
        // A turn cancelled through `control_turn` is already gone; one that finished is not.
        let mut live = turns();
        if live
            .get(&self.id)
            .is_some_and(|registered| registered.same_run(&self.control))
        {
            live.remove(&self.id);
        }
    }
}

/// Registers a turn and returns it with its control. `emit(channel, payload)` hears every
/// control event, tagged with `turnId`; it runs on whichever thread pressed the button (or hit
/// the failed call) and must not block.
pub fn begin_turn(turn_id: &str, emit: impl Fn(&str, Value) + Send + Sync + 'static) -> LiveTurn {
    let tag = turn_id.to_string();
    let control = Control::with_listener(move |payload| {
        let mut payload = payload.clone();
        if !tag.is_empty() {
            payload["turnId"] = Value::String(tag.clone());
        }
        emit(CONTROL_CHANNEL, payload);
    });
    turns().insert(turn_id.to_string(), control.clone());
    LiveTurn {
        id: turn_id.to_string(),
        control,
    }
}

/// `/chat/pause`, `/chat/resume` and `/chat/cancel`: `action` is `pause`, `resume` or
/// `cancel`. Returns the turn's state afterwards (`{"turn_id", "state", ...}`, the sidecar's
/// answer), or `None` when no such turn is live (the sidecar's 404, which the caller treats as
/// done: the turn had just ended).
pub fn control_turn(turn_id: &str, action: &str) -> Option<Value> {
    let control = if action == "cancel" {
        turns().remove(turn_id)?
    } else {
        turns().get(turn_id)?.clone()
    };
    let state = match action {
        "pause" => control.pause(),
        "resume" => control.resume(),
        _ => {
            control.cancel(false);
            json!({ "state": "cancelled" })
        }
    };
    let mut answer = json!({ "turn_id": turn_id });
    if let (Some(map), Some(state)) = (answer.as_object_mut(), state.as_object()) {
        map.extend(state.clone());
    }
    Some(answer)
}
