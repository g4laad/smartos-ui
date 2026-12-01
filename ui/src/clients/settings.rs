/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/.
 */

use serde::de::DeserializeOwned;
use smartos_shared::settings::{
    SettingsPreview, SettingsRequest, SettingsSnapshot, SettingsUpdateResult,
};
use uuid::Uuid;

#[derive(Debug)]
pub struct SettingsError {
    pub message: String,
}

impl From<reqwest::Error> for SettingsError {
    fn from(error: reqwest::Error) -> Self {
        Self { message: format!("Executor request failed: {error}. Reload settings before retrying any update.") }
    }
}

async fn decode<T: DeserializeOwned>(
    response: reqwest::Response,
) -> Result<T, SettingsError> {
    let status = response.status();
    if status.is_success() {
        return Ok(response.json().await?);
    }
    let body: serde_json::Value = response.json().await?;
    let message = body
        .get("message")
        .and_then(|value| value.as_str())
        .unwrap_or("Executor settings request failed");
    Err(SettingsError { message: format!("{status}: {message}") })
}

impl super::ExecutorClient {
    pub async fn get_settings(
        &self,
        id: &Uuid,
    ) -> Result<SettingsSnapshot, SettingsError> {
        decode(self.get(&format!("instance/{id}/settings")).send().await?).await
    }

    pub async fn preview_settings(
        &self,
        id: &Uuid,
        request: &SettingsRequest,
    ) -> Result<SettingsPreview, SettingsError> {
        decode(
            self.post(&format!("instance/{id}/settings/preview"))
                .timeout(self.timeouts.read + self.timeouts.validate)
                .json(request)
                .send()
                .await?,
        )
        .await
    }

    pub async fn update_settings(
        &self,
        id: &Uuid,
        request: &SettingsRequest,
    ) -> Result<SettingsUpdateResult, SettingsError> {
        decode(
            self.post(&format!("instance/{id}/settings"))
                .timeout(
                    self.timeouts.read
                        + self.timeouts.validate
                        + self.timeouts.mutate
                        + self.timeouts.read,
                )
                .json(request)
                .send()
                .await?,
        )
        .await
    }
}
