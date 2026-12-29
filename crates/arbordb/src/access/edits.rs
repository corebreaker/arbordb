//! Edits of a value, and reads after them, for the tests of whatever holds a value that writes edit:
//! each one of a small value ([`each_edit`]), then long runs of them drawn at random ([`Edits`]).
//! Beside them, the check that the reads have the paths remember where the vnodes stand ([`assert_remembers`]).
//!
//! Each path is made once, from the one above it, then serves edit after edit and read after read:
//! so it remembers where the vnodes stand, as the paths of a `store` or of a `load` do,
//! and a vnode that an edit moved, or removed, is another one, or none, where a path remembers it.
//! The same edits of a [`Value`] in memory, each of which follows its path from the root,
//! tell what each edit and each read must answer.

use std::{fmt::Debug, iter};

use super::Reader;
use crate::{
    codec::Depth,
    data::Scalar,
    error::{AdbError, AdbResult},
    path::VPath,
    value::Value,
    vnode::NodeKind,
};

/// The names of the fields that the edits put, and those of the vnodes that they put whole.
const NAMES: [&str; 2] = ["a", "b"];

/// How many steps the edits go below the vnode that most of them take place under.
const LEVELS: usize = 3;

/// An edit of a value.
#[derive(Debug)]
pub(super) enum Edit {
    /// Puts a scalar at a path, in place of the vnode there.
    Scalar(VPath, Scalar),
    /// Puts an empty container at a path, a list when the flag is set, otherwise an object,
    /// in place of the vnode there, unless it is a container of that kind.
    Container(VPath, bool),
    /// Puts a vnode at a path, with all that it holds, in place of the vnode there.
    Vnode(VPath, Value),
    /// Removes the vnode at a path.
    Removal(VPath),
    /// Makes room for an element in the list at a path, before the one at an index, if any (see [`room`](super::room)).
    Room(VPath, usize),
}

impl Edit {
    /// Makes the edit on `value`, and returns whether it removed a vnode.
    pub(super) fn on(&self, value: &mut Value) -> AdbResult<bool> {
        let (at, vnode) = match self {
            Self::Scalar(at, scalar) => (at, Value::Leaf(scalar.clone())),
            Self::Container(at, true) => (at, Value::new_empty_list()),
            Self::Container(at, false) => (at, Value::new_empty_node()),
            Self::Vnode(at, vnode) => (at, vnode.clone()),
            Self::Removal(at) => return Ok(value.remove_value(at)),
            Self::Room(at, index) => {
                let Some(elements) = value.get_value_mut(at).and_then(Value::list_mut) else {
                    return Err(refusal(value, at, NodeKind::List));
                };

                if *index < elements.len() {
                    elements.insert(*index, Value::Leaf(Scalar::Null));
                }

                return Ok(false);
            }
        };

        let kept = matches!(self, Self::Container(..))
            && value
                .subtree(at)
                .is_some_and(|found| found.node_kind() == vnode.node_kind());

        if !kept {
            value.try_set_value(at, vnode, Depth::default())?;
        }

        Ok(false)
    }
}

/// Draws random edits of a value, and the paths of random reads.
pub(super) struct Edits {
    /// The state of the generator, a splitmix64: the same edits are drawn each time.
    state: u64,
    /// The paths from the root down to an object, that one included, below which most edits take place.
    way:   Vec<VPath>,
    /// Those of the vnodes that may stand one step below that object, then two steps below it, and so on.
    below: [Vec<VPath>; LEVELS],
}

impl Edits {
    /// Draws edits most of which take place below an object that stands `steps` steps below the root.
    pub(super) fn new(steps: usize) -> Self {
        let way: Vec<VPath> = iter::successors(Some(VPath::root()), |above| Some(above.child_name("way")))
            .take(steps + 1)
            .collect();

        let mut above = vec![way[steps].clone()];
        let below = std::array::from_fn(|level| {
            let children = above.iter().flat_map(|above| {
                let fields = NAMES.map(|name| above.child_name(name));
                // An object stands above the first level.
                let elements = (0..3).filter(|_| level > 0).map(|index| above.child_index(index));

                fields.into_iter().chain(elements)
            });

            let children: Vec<VPath> = children.collect();
            above.clone_from(&children);

            children
        });

        Self {
            state: steps as u64,
            way,
            below,
        }
    }

    /// A number less than `bound`.
    fn less_than(&mut self, bound: usize) -> usize {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);

        let mut drawn = self.state;
        drawn = (drawn ^ (drawn >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        drawn = (drawn ^ (drawn >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);

        ((drawn ^ (drawn >> 31)) % bound as u64) as usize
    }

    /// One of `among`.
    fn one_of<T: Clone>(&mut self, among: &[T]) -> T {
        among[self.less_than(among.len())].clone()
    }

    /// The next edit of a value, which is `value` so far.
    pub(super) fn draw(&mut self, value: &Value) -> Edit {
        // A leaf in place of the root would refuse all the others, but those of the root itself.
        if value.leaf().is_some() {
            return Edit::Container(VPath::root(), false);
        }

        // An edit on the way takes out all that stands below, which the next ones there put back from nothing.
        if self.less_than(12) == 0 {
            let at = self.one_of(&self.way.clone());

            return match self.less_than(2) {
                0 => Edit::Removal(at),
                _ => Edit::Vnode(at, Value::new_empty_node()),
            };
        }

        let at = self.path();

        match self.less_than(9) {
            0..3 => Edit::Scalar(at, self.scalar()),
            3 | 4 => Edit::Container(at, self.less_than(2) == 0),
            5 => Edit::Vnode(at, self.container(LEVELS)),
            6 => Edit::Room(at, self.less_than(3)),
            _ => Edit::Removal(at),
        }
    }

    /// The path of a vnode that the edits may have put.
    pub(super) fn path(&mut self) -> VPath {
        let level = self.less_than(LEVELS);

        let at = self.less_than(self.below[level].len());

        self.below[level][at].clone()
    }

    /// A scalar, of the width of another one or not.
    fn scalar(&mut self) -> Scalar {
        match self.less_than(4) {
            0 => Scalar::Null,
            1 => Scalar::Str("x".repeat(self.less_than(3))),
            _ => Scalar::I64(self.less_than(100) as i64),
        }
    }

    /// A list or an object that holds a few vnodes, others among them that hold some in turn, `levels` deep at most.
    fn container(&mut self, levels: usize) -> Value {
        let held: Vec<Value> = (0..self.less_than(4))
            .map(|_| match self.less_than(2) {
                0 if levels > 1 => self.container(levels - 1),
                _ => Value::Leaf(self.scalar()),
            })
            .collect();

        match self.less_than(2) {
            0 => Value::List(held),
            _ => Value::Node(NAMES.map(String::from).into_iter().zip(held).collect()),
        }
    }
}

/// How many lists of [`far_down`] hold one another.
const LISTS: usize = 40;

/// A value that holds a scalar far below its root, in lists of one element each.
pub(super) fn far_down() -> Value {
    (0..LISTS).fold(Value::Leaf(Scalar::I64(1)), |held, _| Value::List(vec![held]))
}

/// The path of the innermost list of [`far_down`], made anew: it remembers nothing yet.
pub(super) fn innermost() -> VPath {
    (1..LISTS).fold(VPath::root(), |above, _| above.child_index(0))
}

/// Asserts that each read of the scalar of [`far_down`] through `reader` has the path of the list that holds it
/// remember where that list stands, for the next read below it to start from there:
/// a read that went down from the root each time would answer alike, and only take longer the deeper the value.
#[track_caller]
pub(super) fn assert_remembers(reader: &(impl Reader + ?Sized)) {
    let reads: [&dyn Fn(&VPath) -> String; 7] = [
        &|at| told(reader.scalar_at(at)),
        &|at| told(reader.kind_at(at)),
        &|at| told(reader.leaf_at(at)),
        &|at| told(reader.len_at(at)),
        &|at| told(reader.keys_at(at)),
        &|at| told(reader.exists_at(at)),
        &|at| told(reader.value_at(at)),
    ];

    for (read, name) in reads
        .iter()
        .zip(["scalar", "kind", "leaf", "len", "keys", "exists", "value"])
    {
        let list = innermost();
        assert!(!list.remembers());

        let answer = read(&list.child_index(0));
        assert!(list.remembers(), "{name}: {answer}");
    }
}

/// A value whose lists and objects hold one another below an object that stands `steps` steps below its root,
/// the paths of its vnodes, and of others that it lacks, and each edit of it at one of these paths:
/// a removal, a vnode of each kind that takes the place of the one there, or room made in the list there.
/// Those on the way down to that object are the root, and the two vnodes just above the edits.
pub(super) fn each_edit(steps: usize) -> (Value, Vec<VPath>, Vec<Edit>) {
    let leaf = |n| Value::Leaf(Scalar::I64(n));
    let list = |elements: &[Value]| Value::List(elements.to_vec());
    let object = |fields: &[Value]| {
        let names = NAMES.map(String::from).into_iter();

        Value::Node(names.zip(fields.iter().cloned()).collect())
    };

    // `{ a: [[1], { a: 2 }, [3, 4]], b: { a: [5], b: 6 } }`.
    let below = object(&[
        list(&[list(&[leaf(1)]), object(&[leaf(2)]), list(&[leaf(3), leaf(4)])]),
        object(&[list(&[leaf(5)]), leaf(6)]),
    ]);

    let value = (0..steps).fold(below, |held, _| Value::Node([(String::from("way"), held)].into()));

    let Edits {
        way,
        below,
        ..
    } = Edits::new(steps);
    let on_the_way = way.into_iter().enumerate().filter(|(at, _)| *at == 0 || at + 2 > steps);
    let paths: Vec<VPath> = on_the_way
        .map(|(_, at)| at)
        .chain(below.into_iter().flatten())
        .collect();

    let edits = paths.iter().flat_map(|at| {
        [
            Edit::Removal(at.clone()),
            Edit::Scalar(at.clone(), Scalar::I64(8)),
            Edit::Scalar(at.clone(), Scalar::Null),
            Edit::Container(at.clone(), true),
            Edit::Container(at.clone(), false),
            Edit::Vnode(at.clone(), leaf(8)),
            Edit::Vnode(at.clone(), list(&[leaf(8), list(&[list(&[leaf(9)])])])),
            Edit::Room(at.clone(), 0),
            Edit::Room(at.clone(), 1),
            Edit::Room(at.clone(), 3),
        ]
    });
    let edits = edits.collect();

    (value, paths, edits)
}

/// Asserts that each of `paths` leads through `reader`, after `edit` if there was one, to the vnode that it leads to
/// in `value`.
#[track_caller]
pub(super) fn assert_leads(reader: &(impl Reader + ?Sized), paths: &[VPath], value: &Value, edit: Option<&Edit>) {
    for at in paths {
        let vnode = value.subtree(at);

        assert_eq!(
            reader.kind_at(at).unwrap(),
            vnode.map(Value::node_kind),
            "at '{at}', after {edit:?}"
        );
        assert_eq!(
            reader.scalar_at(at).unwrap().as_ref(),
            vnode.and_then(Value::leaf),
            "at '{at}', after {edit:?}"
        );
    }
}

/// What an edit or a read answers, an error by its text.
pub(super) fn told<T: Debug>(answer: AdbResult<T>) -> String {
    format!("{:?}", answer.map_err(|error| error.to_string()))
}

/// What each read at `at` answers through `reader`.
pub(super) fn reads(reader: &(impl Reader + ?Sized), at: &VPath) -> [String; 7] {
    [
        told(reader.scalar_at(at)),
        told(reader.kind_at(at)),
        told(reader.leaf_at(at)),
        told(reader.len_at(at)),
        told(reader.keys_at(at)),
        told(reader.exists_at(at)),
        told(reader.value_at(at)),
    ]
}

/// What each read at `at` must answer through the reader of a value that is `value`.
pub(super) fn reads_of(value: &Value, at: &VPath) -> [String; 7] {
    let vnode = value.subtree(at);

    let leaf = match vnode {
        Some(Value::Leaf(scalar)) => Ok(scalar),
        _ => Err(refusal(value, at, NodeKind::Leaf)),
    };

    let len = match vnode {
        Some(Value::List(elements)) => Ok(elements.len()),
        _ => Err(refusal(value, at, NodeKind::List)),
    };

    let keys = match vnode {
        Some(Value::Node(fields)) => Ok(fields.keys().collect::<Vec<_>>()),
        _ => Err(refusal(value, at, NodeKind::Object)),
    };

    [
        told(Ok(vnode.and_then(Value::leaf))),
        told(Ok(vnode.map(Value::node_kind))),
        told(leaf),
        told(len),
        told(keys),
        told(Ok(vnode.is_some())),
        // A vnode of any kind will do: one alone is refused, that which lacks what stands at `at`.
        told(vnode.ok_or_else(|| refusal(value, at, NodeKind::Object))),
    ]
}

/// The error of a read at `at` in `value` that needs a vnode of the kind `needed`, and finds none:
/// it names the vnode there, or the one on the way by which a write at `at` would be refused, if one stands there.
fn refusal(value: &Value, at: &VPath, needed: NodeKind) -> AdbError {
    if let Some(vnode) = value.subtree(at) {
        return AdbError::UnexpectedNode {
            path:     at.clone(),
            expected: needed.as_str(),
            found:    vnode.node_kind().as_str(),
        };
    }

    match value.clone().try_set_value(at, Value::default(), Depth::default()) {
        Err(
            error @ AdbError::UnexpectedNode {
                ..
            },
        ) => error,
        _ => AdbError::PathNotFound(at.clone()),
    }
}
