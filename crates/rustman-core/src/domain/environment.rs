use std::collections::{BTreeSet, HashMap};

use serde::{Deserialize, Serialize};

/// A named set of `{{variable}}` values.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppEnvironment {
    pub id: String,
    pub name: String,
    pub variables: HashMap<String, String>,
    /// Variable names explicitly marked as secrets by their source.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub secret_keys: BTreeSet<String>,
    pub is_active: bool,
}
