use serde::{Deserialize, Serialize};

#[derive(Debug, Serialize, Deserialize)]
pub struct Claims {
    pub sub: String, // User ID
    pub exp: u64,    // Expiry timestamp
    pub iss: String, // Issuer
}
