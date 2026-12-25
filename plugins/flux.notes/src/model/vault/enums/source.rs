use serde::{Deserialize, Serialize};

/// Who thought of the note; the person saved it either way.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Source {
    #[default]
    Person,
    /// An agent suggested it.
    Agent,
}
