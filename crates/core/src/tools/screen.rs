use serde_json::Value;

use super::{spec, Risk, Tool, ToolCtx, ToolOutcome};
use crate::error::{Result, TaskCode};
use crate::ports::ToolSpec;
use crate::privacy::CaptureReason;

pub struct ScreenRead;

impl Tool for ScreenRead {
    fn name(&self) -> &'static str {
        "screen_read"
    }

    fn risk(&self, _a: &Value) -> Risk {
        Risk::Read
    }

    fn spec(&self) -> ToolSpec {
        spec(
            "screen_read",
            "Read the screen once through the capture gate. `display` picks a display by index; omit it for the display the cursor is on.",
            serde_json::json!({ "display": { "type": "integer" } }),
            &[],
        )
    }

    fn run(&self, ctx: &ToolCtx, args: &Value) -> Result<ToolOutcome> {
        let Some(screen) = &ctx.screen else {
            return Ok(ToolOutcome::Failed {
                code: TaskCode::Permission.as_str().into(),
                message: "screen_read needs a capture gate; refusing to capture".into(),
            });
        };
        let requested = match args.get("display") {
            None | Some(Value::Null) => None,
            Some(value) => match value.as_u64() {
                Some(index) => Some(index as usize),
                None => {
                    return Ok(ToolOutcome::Failed {
                        code: TaskCode::Unreadable.as_str().into(),
                        message: "display must be a non-negative integer".into(),
                    })
                }
            },
        };
        let guard = screen.gate.authorize(CaptureReason::Task);
        let captured = screen.source.capture_all(&guard);
        guard.close();
        let shots = captured?;
        if shots.is_empty() {
            return Ok(ToolOutcome::Failed {
                code: TaskCode::Unreadable.as_str().into(),
                message: "no display to read".into(),
            });
        }
        let cursor = shots
            .iter()
            .position(|s| s.display.is_cursor_display)
            .unwrap_or(0);
        let picked = requested.unwrap_or(cursor);
        let Some(shot) = shots.get(picked) else {
            return Ok(ToolOutcome::Failed {
                code: TaskCode::Unreadable.as_str().into(),
                message: format!(
                    "display {picked} is out of range ({} available)",
                    shots.len()
                ),
            });
        };
        Ok(ToolOutcome::Ok {
            summary: format!("display {} captured", shot.display.index),
            data: serde_json::json!({
                "screen_index": shot.display.index,
                "jpeg": shot.png,
            }),
        })
    }
}
