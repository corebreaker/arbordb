//! [`NodeKind`] — the three shapes a node inside a stored [`Value`](crate::Value)
//! can take (object, list, scalar leaf), as reported by the public API.

/// The kind of a vnode inside a stored value, as reported by the public API.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum NodeKind {
    /// A map from field names to child nodes.
    Object,
    /// A zero-based sequence of child nodes.
    List,
    /// A single scalar value.
    Leaf,
}

impl NodeKind {
    /// The name of this kind, as an [`UnexpectedNode`](crate::AdbError::UnexpectedNode) error names it.
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            NodeKind::Object => "object",
            NodeKind::List => "list",
            NodeKind::Leaf => "leaf",
        }
    }
}
