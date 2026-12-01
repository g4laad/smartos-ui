/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/.
 */

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Only settings deliberately editable by the first-release editor.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SettingsValues {
    pub alias: Option<String>,
    pub autoboot: bool,
}

impl SettingsValues {
    pub fn changes_to(&self, desired: &Self) -> SettingsPatch {
        SettingsPatch {
            alias: if self.alias == desired.alias {
                None
            } else {
                desired.alias.clone()
            },
            autoboot: (self.autoboot != desired.autoboot)
                .then_some(desired.autoboot),
        }
    }
}

/// This safe projection, never the full native VM JSON, forms the stale token.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SettingsConfig {
    pub uuid: Uuid,
    pub brand: String,
    pub state: String,
    pub values: SettingsValues,
}

#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SettingsSnapshot {
    pub config: SettingsConfig,
    pub token: String,
}

#[derive(
    Clone, Debug, Default, Deserialize, Serialize, JsonSchema, PartialEq, Eq,
)]
#[serde(deny_unknown_fields)]
pub struct SettingsPatch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub autoboot: Option<bool>,
}

impl SettingsPatch {
    pub fn is_empty(&self) -> bool {
        self.alias.is_none() && self.autoboot.is_none()
    }

    pub fn apply_to(&self, current: &SettingsValues) -> SettingsValues {
        SettingsValues {
            alias: self.alias.clone().or_else(|| current.alias.clone()),
            autoboot: self.autoboot.unwrap_or(current.autoboot),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SettingsRequest {
    pub expected_token: String,
    pub changes: SettingsPatch,
}

#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SettingsPreview {
    pub before: SettingsSnapshot,
    pub after: SettingsValues,
    pub changes: SettingsPatch,
    pub validation_message: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SettingsUpdateResult {
    pub applied: bool,
    /// None means the update succeeded but the authoritative re-read failed.
    pub current: Option<SettingsSnapshot>,
    pub message: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patch_rejects_non_allowlisted_native_properties() {
        for field in ["customer_metadata", "brand", "ram", "cpu_cap", "disks"] {
            let json = format!("{{\"{field}\":42}}");
            assert!(serde_json::from_str::<SettingsPatch>(&json).is_err());
        }
    }

    #[test]
    fn changing_alias_does_not_send_unchanged_autoboot() {
        let before =
            SettingsValues { alias: Some("before".into()), autoboot: true };
        let after =
            SettingsValues { alias: Some("after".into()), autoboot: true };
        assert_eq!(
            serde_json::to_value(before.changes_to(&after)).unwrap(),
            serde_json::json!({"alias":"after"})
        );
    }

    #[test]
    fn explicit_false_is_not_confused_with_omission() {
        let patch: SettingsPatch =
            serde_json::from_str("{\"autoboot\":false}").unwrap();
        let before = SettingsValues { alias: None, autoboot: true };
        assert_eq!(
            patch.apply_to(&before),
            SettingsValues { alias: None, autoboot: false }
        );
    }
}
