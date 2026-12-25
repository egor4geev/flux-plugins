use crate::app::{CodeChange, PasswordChange, Sharing};

/// The dialog over the notes.
pub(crate) enum Dialog {
    Password(PasswordChange),
    /// A new recovery code, not in force yet.
    Code(Box<CodeChange>),
    /// A note for a chat's field.
    Send(Sharing),
}
