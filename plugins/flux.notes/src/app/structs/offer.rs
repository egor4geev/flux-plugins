use zeroize::{Zeroize, ZeroizeOnDrop};

/// A note an agent suggested.
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub(crate) struct Offer {
    pub(in crate::app) call: u64,
    pub(in crate::app) title: String,
    pub(in crate::app) text: String,
    /// The person wants to edit it before it is written.
    pub(in crate::app) edit: bool,
}
