/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/.
 */

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Only settings deliberately editable by the first-release editor.
#[derive(
    Clone, Debug, Default, Deserialize, Serialize, JsonSchema, PartialEq, Eq,
)]
#[serde(deny_unknown_fields)]
pub struct SettingsValues {
    pub alias: Option<String>,
    pub autoboot: bool,
    pub cpu_cap: Option<u64>,
    pub cpu_shares: Option<u64>,
    pub max_physical_memory: Option<u64>,
    pub max_locked_memory: Option<u64>,
    pub max_swap: Option<u64>,
    pub quota: Option<u64>,
    pub ram: Option<u64>,
    pub vcpus: Option<u64>,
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
            cpu_cap: (self.cpu_cap != desired.cpu_cap)
                .then_some(desired.cpu_cap)
                .flatten(),
            cpu_shares: (self.cpu_shares != desired.cpu_shares)
                .then_some(desired.cpu_shares)
                .flatten(),
            max_physical_memory: (self.max_physical_memory
                != desired.max_physical_memory)
                .then_some(desired.max_physical_memory)
                .flatten(),
            max_locked_memory: (self.max_locked_memory
                != desired.max_locked_memory)
                .then_some(desired.max_locked_memory)
                .flatten(),
            max_swap: (self.max_swap != desired.max_swap)
                .then_some(desired.max_swap)
                .flatten(),
            quota: (self.quota != desired.quota)
                .then_some(desired.quota)
                .flatten(),
            ram: (self.ram != desired.ram).then_some(desired.ram).flatten(),
            vcpus: (self.vcpus != desired.vcpus)
                .then_some(desired.vcpus)
                .flatten(),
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

impl SettingsConfig {
    pub fn supports_cpu_settings(&self) -> bool {
        matches!(
            self.brand.as_str(),
            "joyent" | "joyent-minimal" | "builder" | "lx" | "bhyve" | "kvm"
        )
    }

    pub fn supports_os_settings(&self) -> bool {
        matches!(
            self.brand.as_str(),
            "joyent" | "joyent-minimal" | "builder" | "lx"
        )
    }

    pub fn supports_hvm_settings(&self) -> bool {
        matches!(self.brand.as_str(), "bhyve" | "kvm")
    }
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_cap: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_shares: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_physical_memory: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_locked_memory: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_swap: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ram: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vcpus: Option<u64>,
}

impl SettingsPatch {
    pub fn is_empty(&self) -> bool {
        self.alias.is_none()
            && self.autoboot.is_none()
            && self.cpu_cap.is_none()
            && self.cpu_shares.is_none()
            && !self.has_os_changes()
            && !self.has_hvm_changes()
    }

    pub fn has_os_changes(&self) -> bool {
        self.max_physical_memory.is_some()
            || self.max_locked_memory.is_some()
            || self.max_swap.is_some()
            || self.quota.is_some()
    }

    pub fn has_hvm_changes(&self) -> bool {
        self.ram.is_some() || self.vcpus.is_some()
    }

    pub fn apply_to(&self, current: &SettingsValues) -> SettingsValues {
        SettingsValues {
            alias: self.alias.clone().or_else(|| current.alias.clone()),
            autoboot: self.autoboot.unwrap_or(current.autoboot),
            cpu_cap: self.cpu_cap.or(current.cpu_cap),
            cpu_shares: self.cpu_shares.or(current.cpu_shares),
            max_physical_memory: self
                .max_physical_memory
                .or(current.max_physical_memory),
            max_locked_memory: self
                .max_locked_memory
                .or(current.max_locked_memory),
            max_swap: self.max_swap.or(current.max_swap),
            quota: self.quota.or(current.quota),
            ram: self.ram.or(current.ram),
            vcpus: self.vcpus.or(current.vcpus),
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
        for field in ["customer_metadata", "brand", "disks"] {
            let json = format!("{{\"{field}\":42}}");
            assert!(serde_json::from_str::<SettingsPatch>(&json).is_err());
        }
    }

    #[test]
    fn changing_alias_does_not_send_unchanged_autoboot() {
        let before = SettingsValues {
            alias: Some("before".into()),
            autoboot: true,
            cpu_cap: Some(300),
            cpu_shares: Some(100),
            ..SettingsValues::default()
        };
        let after = SettingsValues {
            alias: Some("after".into()),
            autoboot: true,
            cpu_cap: Some(300),
            cpu_shares: Some(100),
            ..SettingsValues::default()
        };
        assert_eq!(
            serde_json::to_value(before.changes_to(&after)).unwrap(),
            serde_json::json!({"alias":"after"})
        );
    }

    #[test]
    fn explicit_false_is_not_confused_with_omission() {
        let patch: SettingsPatch =
            serde_json::from_str("{\"autoboot\":false}").unwrap();
        let before = SettingsValues {
            alias: None,
            autoboot: true,
            cpu_cap: None,
            cpu_shares: None,
            ..SettingsValues::default()
        };
        assert_eq!(
            patch.apply_to(&before),
            SettingsValues {
                alias: None,
                autoboot: false,
                cpu_cap: None,
                cpu_shares: None,
                ..SettingsValues::default()
            }
        );
    }
}
