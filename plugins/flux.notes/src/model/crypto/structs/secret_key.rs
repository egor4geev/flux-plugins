use zeroize::Zeroizing;

/// 32 bytes that open something; wiped from the memory when dropped, never printed.
#[derive(Clone)]
pub(crate) struct SecretKey(pub(in crate::model::crypto) Zeroizing<[u8; 32]>);
