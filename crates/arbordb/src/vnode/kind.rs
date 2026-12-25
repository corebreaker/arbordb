//! [`NodeKind`] — the three shapes a node inside a stored [`Value`](crate::Value)
//! can take (object, list, scalar leaf), as reported by the public API.

use crate::path::Segment;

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
    /// The kind of the container that `step` steps into: an object for a name, a list for an index.
    pub(crate) fn container_of(step: &Segment) -> Self {
        match step {
            Segment::Name(_) => NodeKind::Object,
            Segment::Index(_) => NodeKind::List,
        }
    }

    /// The name of this kind, as an [`UnexpectedNode`](crate::AdbError::UnexpectedNode) error names it.
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            NodeKind::Object => "object",
            NodeKind::List => "list",
            NodeKind::Leaf => "leaf",
        }
    }
}
