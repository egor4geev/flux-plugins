/// What is done with the password.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PasswordChange {
    Set,
    Change,
    Remove,
}
