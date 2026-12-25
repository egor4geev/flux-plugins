/// Where the text of the open note is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SaveState {
    /// Not touched since it was opened.
    Untouched,
    /// Typed; it is written once the typing stops.
    Saving,
    Saved,
    /// The writing failed: the text is only in the window.
    Failed,
}
