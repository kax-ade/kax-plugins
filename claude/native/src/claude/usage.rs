//! Context-window occupancy for a live Claude session, as a `usage_update` (#1383).
//!
//! The client's long-conversation hint reads `used / size`. Neither number is on one frame:
//!
//! - **`used`** is the last *top-level* model call's prompt plus its output — `input_tokens +
//!   cache_read_input_tokens + cache_creation_input_tokens + output_tokens` on the `assistant`
//!   frame's `message.usage`. A subagent's call (`parent_tool_use_id` set) runs in its own context
//!   and says nothing about the parent's, so it is ignored. The `result` frame's own `usage` is a
//!   *sum* over the turn's calls, which overstates occupancy once a turn makes more than one call.
//! - **`size`** is `modelUsage[<model>].contextWindow` on the `result` frame (measured on the CLI:
//!   `"claude-opus-5-5[1m]": { "contextWindow": 1000000, "canonicalModel": "claude-opus-5-5" }`).
//!
//! So a reading is emitted once per turn, on its `result`, when both are known. Nothing is invented:
//! a turn with no readable window yields no event rather than a `size` of zero.

use cadre_protocol::generated::EventKind;
use serde_json::{json, Value};

use cadre_adapter::types::NormalizedEvent;

/// What the tracker remembers between frames.
#[derive(Debug, Default)]
pub struct ContextUsage {
    /// The newest top-level call's occupancy and the model that made it.
    last: Option<(u64, Option<String>)>,
}

fn count(usage: &Value, key: &str) -> u64 {
    usage.get(key).and_then(Value::as_u64).unwrap_or(0)
}

impl ContextUsage {
    /// Observe one SDK message; returns a `usage_update` when this one completes a reading.
    pub fn observe(&mut self, message: &Value) -> Option<NormalizedEvent> {
        match message.get("type").and_then(Value::as_str)? {
            "assistant" => {
                if message
                    .get("parent_tool_use_id")
                    .is_some_and(|parent| !parent.is_null())
                {
                    return None;
                }
                let inner = message.get("message")?;
                let usage = inner.get("usage")?;
                let used = count(usage, "input_tokens")
                    + count(usage, "cache_read_input_tokens")
                    + count(usage, "cache_creation_input_tokens")
                    + count(usage, "output_tokens");
                if used > 0 {
                    let model = inner
                        .get("model")
                        .and_then(Value::as_str)
                        .map(str::to_string);
                    self.last = Some((used, model));
                }
                None
            }
            "result" => {
                let (used, model) = self.last.clone()?;
                let size = window(message.get("modelUsage")?, model.as_deref())?;
                Some(NormalizedEvent::new(
                    EventKind::UsageUpdate,
                    json!({ "used": used, "size": size }),
                ))
            }
            _ => None,
        }
    }
}

/// The context window of the model that made the last call, else the largest one reported.
///
/// `modelUsage` is keyed by the model *as requested* (`claude-opus-5-5[1m]`), and the `assistant`
/// frame names it canonically (`claude-opus-5-5`), so the match is on `canonicalModel` or on the key
/// with its `[…]` modifier removed. The fallback to the largest covers a turn whose only other
/// entries are smaller subagent models.
fn window(model_usage: &Value, model: Option<&str>) -> Option<u64> {
    let entries = model_usage.as_object()?;
    let size_of = |entry: &Value| {
        entry
            .get("contextWindow")
            .and_then(Value::as_u64)
            .filter(|size| *size > 0)
    };
    if let Some(model) = model {
        let matched = entries.iter().find(|(key, entry)| {
            entry.get("canonicalModel").and_then(Value::as_str) == Some(model)
                || key.split('[').next() == Some(model)
        });
        if let Some(size) = matched.and_then(|(_, entry)| size_of(entry)) {
            return Some(size);
        }
    }
    entries.values().filter_map(size_of).max()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assistant(parent: Value, input: u64, cached: u64, output: u64) -> Value {
        json!({ "type": "assistant", "parent_tool_use_id": parent, "message": {
            "model": "claude-opus-5-5", "content": [],
            "usage": { "input_tokens": input, "cache_read_input_tokens": cached,
                       "cache_creation_input_tokens": 0, "output_tokens": output } } })
    }

    fn result() -> Value {
        json!({ "type": "result", "subtype": "success", "is_error": false,
            "usage": { "input_tokens": 999_999 },
            "modelUsage": {
                "claude-haiku-4-5": { "contextWindow": 200_000, "canonicalModel": "claude-haiku-4-5" },
                "claude-opus-5-5[1m]": { "contextWindow": 1_000_000, "canonicalModel": "claude-opus-5-5" } } })
    }

    #[test]
    fn a_turn_reports_its_last_top_level_call_against_its_models_window() {
        let mut usage = ContextUsage::default();
        assert!(usage
            .observe(&assistant(Value::Null, 100, 20_000, 50))
            .is_none());
        assert!(usage
            .observe(&assistant(Value::Null, 200, 30_000, 300))
            .is_none());
        // A subagent's call is its own context and must not move the parent's reading.
        assert!(usage
            .observe(&assistant(json!("toolu_1"), 1, 900_000, 1))
            .is_none());
        let event = usage.observe(&result()).expect("a reading");
        assert_eq!(event.kind, EventKind::UsageUpdate);
        assert_eq!(event.data, json!({ "used": 30_500, "size": 1_000_000 }));
    }

    #[test]
    fn no_call_or_no_window_reports_nothing() {
        let mut usage = ContextUsage::default();
        assert!(usage.observe(&result()).is_none(), "no call seen yet");
        usage.observe(&assistant(Value::Null, 10, 0, 1));
        let mut bare = result();
        bare["modelUsage"] = json!({});
        assert!(
            usage.observe(&bare).is_none(),
            "no window is not a size of zero"
        );
    }
}
