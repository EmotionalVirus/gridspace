#[derive(Debug, Clone, PartialEq, Default)]
pub enum Action {
    Shutdown,
    ChangeTitle(String),
    /// gridspace patch: a finished mouse selection to put on the clipboard.
    CopyToClipboard(String),
    /// gridspace patch: a link or path was clicked; the app opens it.
    OpenLink(crate::links::LinkTarget),
    #[default]
    Ignore,
}
