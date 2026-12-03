//! The shapes of the portal's larger request bodies (REQ-NFR-116).
//!
//! A body is read into one of these typed structs, never straight into a `serde_json::Value`: a `Value` tree of
//! small objects takes about a hundred times the bytes of its text, so a 384 KiB body could cost tens of megabytes.
//! A typed read refuses the wrong shape at its first wrong token, skips fields nobody reads without keeping them,
//! and keeps at most a fixed number of list entries. What is passed on to the main loop is then rebuilt as a
//! `Value` from the checked struct, whose size is bounded by the text it came from.

use crate::extensions::{EXPORT_FORMAT, MAX_IMPORT_FILES, SKILL_FOLDER_FORMAT, Skill};
use crate::leanjson::{Capped, Num, Str};
use crate::skillfolder::SkillFile;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use serde_json::{Map, Value, json};

/// The most skills one export file may carry; more than a device can keep (`MAX_SKILLS`), so the ones after are
/// refused one by one with a reason, and none beyond this is read.
const MAX_EXPORTED_SKILLS: usize = 64;

/// A skill as the page sends it to add or edit one. A field left out stays out (an edit then keeps the old
/// value, see `Extensions::skill_edit`); unknown fields are refused, as `Skill` refuses them.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SkillIn {
    name: String,
    instructions: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    tools: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    needs_review: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    files: Option<Vec<SkillFile>>,
}

/// Why a skill body could not be read, worded as the device words it.
pub(super) const BAD_SKILL: &str = "A skill needs a name and instructions.";

impl SkillIn {
    /// The skill as the main loop takes it.
    pub(super) fn into_value(self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }
}

/// `POST /api/skills/{action}` for every action but `import`: the skill's name, and the edit or the switch.
#[derive(Deserialize, Default)]
#[serde(default)]
pub(super) struct SkillActionIn {
    pub(super) name: Str,
    skill: Option<Box<RawValue>>,
    enabled: Option<Box<RawValue>>,
}

impl SkillActionIn {
    /// The edited skill, when it is one.
    pub(super) fn skill(&self) -> Option<SkillIn> {
        serde_json::from_str(self.skill.as_ref()?.get()).ok()
    }

    /// `enabled` when it is `true` or `false`.
    pub(super) fn enabled(&self) -> Option<bool> {
        match self.enabled.as_ref()?.get() {
            "true" => Some(true),
            "false" => Some(false),
            _ => None,
        }
    }
}

/// `POST /api/skills/import`: a file made by Export (`format`, `version`, `skills`) or a skill folder (`format`,
/// `files`). The lists are kept as their text until the format says which one is read.
#[derive(Deserialize, Default)]
#[serde(default)]
pub(super) struct ImportIn {
    format: Str,
    version: Num,
    skills: Option<Box<RawValue>>,
    files: Option<Box<RawValue>>,
}

impl ImportIn {
    /// The import as the main loop takes it (`skills_in_import` in `extensions`). A list of the wrong shape is
    /// passed on as `null`, which the main loop refuses with its own words; a list longer than can be imported
    /// is passed on one entry too long, so it is refused as too long.
    pub(super) fn into_value(self) -> Value {
        let format = self.format.as_str();
        let mut out = Map::new();
        out.insert("format".into(), json!(format));
        if let Some(n) = self.version.0 {
            out.insert("version".into(), json!(n));
        }
        if format == EXPORT_FORMAT {
            let skills = self
                .skills
                .as_deref()
                .and_then(|raw| {
                    serde_json::from_str::<Capped<Box<RawValue>, MAX_EXPORTED_SKILLS>>(raw.get())
                        .ok()
                })
                .map(|list| {
                    // Each entry on its own, so one in the wrong shape is reported and the others still import.
                    Value::Array(
                        list.0
                            .iter()
                            .map(|raw| {
                                serde_json::from_str::<Skill>(raw.get())
                                    .ok()
                                    .and_then(|s| serde_json::to_value(s).ok())
                                    .unwrap_or(Value::Null)
                            })
                            .collect(),
                    )
                });
            out.insert("skills".into(), skills.unwrap_or(Value::Null));
        } else if format == SKILL_FOLDER_FORMAT {
            let files = self
                .files
                .as_deref()
                .and_then(|raw| {
                    serde_json::from_str::<Capped<SkillFile, { MAX_IMPORT_FILES + 1 }>>(raw.get())
                        .ok()
                })
                .and_then(|list| serde_json::to_value(list.0).ok());
            out.insert("files".into(), files.unwrap_or(Value::Null));
        }
        Value::Object(out)
    }
}

/// One setting's new value: text, a number, `true` or `false`, or `null` to clear it. A list or an object is no
/// setting's value and is refused at once.
#[derive(Debug)]
pub(super) struct SettingValue(pub(super) Value);

impl<'de> Deserialize<'de> for SettingValue {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl serde::de::Visitor<'_> for V {
            type Value = SettingValue;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("text, a number, true, false or null")
            }
            fn visit_bool<E: serde::de::Error>(self, b: bool) -> Result<SettingValue, E> {
                Ok(SettingValue(json!(b)))
            }
            fn visit_i64<E: serde::de::Error>(self, n: i64) -> Result<SettingValue, E> {
                Ok(SettingValue(json!(n)))
            }
            fn visit_u64<E: serde::de::Error>(self, n: u64) -> Result<SettingValue, E> {
                Ok(SettingValue(json!(n)))
            }
            fn visit_f64<E: serde::de::Error>(self, n: f64) -> Result<SettingValue, E> {
                Ok(SettingValue(json!(n)))
            }
            fn visit_str<E: serde::de::Error>(self, s: &str) -> Result<SettingValue, E> {
                Ok(SettingValue(json!(s)))
            }
            fn visit_unit<E: serde::de::Error>(self) -> Result<SettingValue, E> {
                Ok(SettingValue(Value::Null))
            }
            fn visit_none<E: serde::de::Error>(self) -> Result<SettingValue, E> {
                Ok(SettingValue(Value::Null))
            }
        }
        d.deserialize_any(V)
    }
}

/// `PUT /api/settings`: an object of `{key: value}`.
pub(super) type SettingsIn = std::collections::BTreeMap<String, SettingValue>;

/// The change as `Settings::change` takes it.
pub(super) fn settings_value(patch: SettingsIn) -> Value {
    Value::Object(patch.into_iter().map(|(k, v)| (k, v.0)).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    // REQ-NFR-116: an import keeps the shape the main loop reads, and only as much of it as can be imported.
    #[test]
    fn an_import_body_is_read_typed_and_bounded() {
        let folder: ImportIn = serde_json::from_str(
            r#"{"format":"skill-folder","files":[{"path":"tea/SKILL.md","text":"x"}],"junk":[{"a":0},{"a":0}]}"#,
        )
        .unwrap();
        assert_eq!(
            folder.into_value(),
            json!({"format":"skill-folder","files":[{"path":"tea/SKILL.md","text":"x"}]})
        );
        let many = format!(
            r#"{{"format":"skill-folder","files":[{}]}}"#,
            vec![r#"{"path":"a/SKILL.md","text":"x"}"#; 500].join(",")
        );
        let v = serde_json::from_str::<ImportIn>(&many)
            .unwrap()
            .into_value();
        assert_eq!(
            v["files"].as_array().unwrap().len(),
            MAX_IMPORT_FILES + 1,
            "one too many is kept"
        );
        let wrong: ImportIn =
            serde_json::from_str(r#"{"format":"skill-folder","files":[0,0,0]}"#).unwrap();
        assert_eq!(wrong.into_value()["files"], Value::Null);
        let export: ImportIn = serde_json::from_str(
            r#"{"format":"clawdot-skills","version":1,"skills":[{"name":"a","instructions":"b"},{"x":1},7]}"#,
        )
        .unwrap();
        let v = export.into_value();
        assert_eq!(v["version"], 1);
        assert_eq!(v["skills"][0]["name"], "a");
        assert_eq!(
            (&v["skills"][1], &v["skills"][2]),
            (&Value::Null, &Value::Null)
        );
        let other: ImportIn = serde_json::from_str(r#"{"hello":[{"a":0}]}"#).unwrap();
        assert_eq!(other.into_value(), json!({"format": ""}));
    }

    // REQ-NFR-116: a skill keeps exactly the fields that were sent, so an edit still keeps what it leaves out.
    #[test]
    fn a_skill_body_keeps_only_the_fields_sent() {
        let s: SkillIn =
            serde_json::from_str(r#"{"name":"Tea","instructions":"Brew.","enabled":true}"#)
                .unwrap();
        assert_eq!(
            s.into_value(),
            json!({"name":"Tea","instructions":"Brew.","enabled":true})
        );
        assert!(
            serde_json::from_str::<SkillIn>(r#"{"name":"Tea","instructions":"x","extra":[{}]}"#)
                .is_err()
        );
        assert!(serde_json::from_str::<SkillIn>(r#"{"x":[{"a":0},{"a":0}]}"#).is_err());
        let act: SkillActionIn = serde_json::from_str(
            r#"{"name":"Tea","enabled":true,"skill":{"name":"T","instructions":"i"}}"#,
        )
        .unwrap();
        assert_eq!((act.name.as_str(), act.enabled()), ("Tea", Some(true)));
        assert!(act.skill().is_some());
        let odd: SkillActionIn = serde_json::from_str(r#"{"enabled":"yes","skill":[1]}"#).unwrap();
        assert_eq!((odd.enabled(), odd.skill().is_none()), (None, true));
    }

    // REQ-NFR-116: a setting's value is a scalar; a list or an object is refused before it is built.
    #[test]
    fn a_setting_value_is_a_scalar() {
        let ok: SettingsIn = serde_json::from_str(
            r#"{"zone":"UTC","notes":true,"daily_spend_usd":1.5,"voice":null}"#,
        )
        .unwrap();
        assert_eq!(
            settings_value(ok),
            json!({"zone":"UTC","notes":true,"daily_spend_usd":1.5,"voice":null})
        );
        assert!(serde_json::from_str::<SettingsIn>(r#"{"zone":[{"a":0}]}"#).is_err());
        assert!(serde_json::from_str::<SettingsIn>(r#"[1,2]"#).is_err());
    }
}
