//! Settings: saving a change and exporting the saved settings (REQ-CFG-037..040, 065).

use super::bodies::{SettingsIn, settings_value};
use super::common::{
    MAX_TOOL_BODY, Resp, attachment, error, fail_reply, json_reply, large_body_turn,
};
use crate::app::{Core, Op};
use crate::http::{BODY_TIMEOUT, read_body};
use hyper::StatusCode;
use hyper::body::Incoming;
use serde_json::{Value, json};

/// `GET /api/settings`: every setting with its value, where the value came from, and what it may be.
pub(super) fn get(core: &Core) -> Resp {
    json_reply(StatusCode::OK, &core.ui_settings())
}

/// `PUT /api/settings`: save the changes in the body (an object of `{key: value|null}`).
/// The body is read as `{key: scalar}` (REQ-NFR-116), in a turn of its own (REQ-NFR-117).
pub(super) async fn put(core: &Core, body: Incoming) -> Resp {
    let patch = {
        let _turn = match large_body_turn().await {
            Ok(t) => t,
            Err(r) => return r,
        };
        let Some(bytes) = read_body(body, MAX_TOOL_BODY, BODY_TIMEOUT).await else {
            return error(StatusCode::PAYLOAD_TOO_LARGE, "body too large or too slow");
        };
        match serde_json::from_slice::<SettingsIn>(&bytes) {
            Ok(p) => settings_value(p),
            Err(_) => {
                return error(
                    StatusCode::BAD_REQUEST,
                    "Send the settings to change as a JSON object, for example {\"zone\":\"Europe/Berlin\"}, where each value is text, a number, true, false or null.",
                );
            }
        }
    };
    change_settings(core, &patch).await
}

/// `GET /api/settings/export`: the saved settings as a file the page offers for download (REQ-CFG-065).
pub(super) fn export_settings(core: &Core) -> Resp {
    let v = core.export_settings();
    if v.is_null() {
        return error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Settings are not available yet.",
        );
    }
    attachment(json_reply(StatusCode::OK, &v), "clawdot-settings.json")
}

/// Save a change to settings, then tell the main loop to apply what can apply now (REQ-CFG-037..040).
async fn change_settings(core: &Core, patch: &Value) -> Resp {
    let (mut listing, live) = match core.change_settings(patch) {
        Ok(r) => r,
        Err(f) => return fail_reply(&f),
    };
    if let Err(f) = core.portal_call(Op::Settings(live)).await {
        listing["note"] = json!(format!(
            "Saved. {f} The live settings will apply the next time ClawDot starts."
        ));
    }
    json_reply(StatusCode::OK, &listing)
}
