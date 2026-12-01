use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Deserialize, Serialize, JsonSchema)]
pub struct VerifyPasswordRequest {
    pub password: String,
}

#[derive(Deserialize, Serialize, JsonSchema)]
pub struct VerifyPasswordResponse {
    pub valid: bool,
}
