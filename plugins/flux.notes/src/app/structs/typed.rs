use zeroize::Zeroizing;

/// Passwords and codes as they are typed.
#[derive(Default)]
pub(in crate::app) struct Typed {
    pub(in crate::app) current: Zeroizing<String>,
    pub(in crate::app) password: Zeroizing<String>,
    pub(in crate::app) again: Zeroizing<String>,
    pub(in crate::app) code: Zeroizing<String>,
}
