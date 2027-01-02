//! The walk over a whole value, which reads each byte of its blob once.
//!
//! The encoder writes each vnode once, and records its offset once, in the container that holds it.
//! In a corrupted blob, several offsets may lead to one vnode:
//! ten lists, each of which holds the next one ten times over, would make ten billion vnodes
//! out of a few hundred bytes.
//! So a walk takes the bytes of each vnode that it reads out of those of the blob ([`Unread`]),
//! and fails with [`Corrupt`](crate::error::AdbError::Corrupt) once it would read some of them again:
//! what it makes of a value, and the time that it takes, keep to the size of its blob.
//!
//! In version 2, the objects of a sound value share the names of their fields, and the lists that these make.
//! Each field takes a byte of its object, so that a walk reads the lists in a time that keeps to the size of the blob
//! too. The bytes of the names have a bound of their own ([`Unread::take_name`]).
//!
//! A walk opens each container where it keeps it ([`Elements::open`], [`Fields::open`]), before it reads it there:
//! to hand it back opened, or to a loop, through memory, would take longer than to read the names of a small object.

use std::{collections::BTreeMap, slice::Iter};

use super::{
    archived::ArchivedNode,
    bounds::{capacity, Unread},
    fields::FieldList,
    layout::{Element, Field, Widths, CONTAINER_LEN, SHORT_LEAF, SHORT_LIST, SHORT_OBJECT},
    leaf::put_leaf,
    numbers::{split_number, Numbers},
    read::{read_u32, truncated, walk_name},
    Reader,
};

use crate::{
    data::Scalar,
    error::{AdbError, AdbResult},
    value::Value,
    vnode::NodeKind,
};

/// Where the children of a container stand, those that a walk has not read yet.
///
/// In version 1, the container holds the offset of each of them, and in version 2, how far before it each one stands.
/// So that a walk has no branch on the version, the offset of a child is `start + (number ^ flip)`:
/// the number itself, or, since `!number` is `-number - 1`, the offset of the container less the number.
struct Offsets<'a> {
    /// The numbers that the container holds.
    numbers: Numbers<'a>,
    /// Nothing in version 1, and the offset that follows that of the container in version 2.
    start:   u32,
    /// No bit in version 1, and each of them in version 2.
    flip:    u32,
}

impl<'a> Offsets<'a> {
    /// Those of a container that is not open.
    const NONE: Self = Self::told(Numbers::NONE);

    /// Those that `numbers`, of version 1, are.
    #[inline]
    const fn told(numbers: Numbers<'a>) -> Self {
        Self {
            numbers,
            start: 0,
            flip: 0,
        }
    }

    /// Those that stand as far before `container` as `numbers`, of version 2, tell.
    #[inline]
    fn before(container: ArchivedNode<'a>, numbers: Numbers<'a>) -> Self {
        Self {
            numbers,
            start: container.offset().wrapping_add(1),
            flip: u32::MAX,
        }
    }

    /// The next one.
    #[inline(always)]
    fn next(&mut self) -> Option<u32> {
        Some(self.start.wrapping_add(self.numbers.next()? ^ self.flip))
    }
}

/// How many children are left in a container that is not open yet: more than any holds.
const CLOSED: usize = usize::MAX;

/// Fails, in a build with debug assertions, where a container is read before it is open,
/// as `left` tells, how many children it has left: it would pass for an empty one.
#[inline(always)]
fn debug_assert_open(left: usize) {
    debug_assert!(left != CLOSED, "a walk opens a container before it reads it");
}

/// The elements of a list, in order, once it is [open](Self::open).
pub(crate) struct Elements<'a> {
    /// The list.
    list:    ArchivedNode<'a>,
    /// How many are left.
    left:    usize,
    /// Where they stand.
    offsets: Offsets<'a>,
}

impl<'a> Elements<'a> {
    /// Opens the list, on a walk that takes its bytes out of `unread`, not those of its elements.
    pub(crate) fn open(&mut self, unread: &Unread<'a>) -> AdbResult<()> {
        let list = self.list;
        let tag = list.tag()?;
        if tag < SHORT_LIST {
            let table: &[Element] = list.table()?;
            unread.take(CONTAINER_LEN + size_of_val(table))?;

            self.left = table.len();
            self.offsets = Offsets::told(Numbers::of_entries(table, 0));

            return Ok(());
        }

        let widths = Widths::told_by(tag);
        let (count, distances) = split_number(list.body(), widths.head).ok_or_else(truncated)?;
        let distances = Numbers::read(list.blob(), distances, count, widths.each)?;
        unread.take(1 + count as usize * widths.each)?;

        self.left = count as usize;
        self.offsets = Offsets::before(list, distances);

        Ok(())
    }
}

impl<'a> Iterator for Elements<'a> {
    type Item = AdbResult<ArchivedNode<'a>>;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        debug_assert_open(self.left);

        let off = self.offsets.next()?;
        self.left -= 1;

        Some(self.list.child(off))
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.left, Some(self.left))
    }
}

impl ExactSizeIterator for Elements<'_> {}

/// The fields of an object, each its name and its vnode, in name order, once it is [open](Self::open).
pub(crate) struct Fields<'a, 'u> {
    /// The object.
    object:  ArchivedNode<'a>,
    /// The bytes that the walk may still read.
    unread:  &'u Unread<'a>,
    /// How many are left.
    left:    usize,
    /// The names of those that are left.
    names:   Names<'a>,
    /// Where their vnodes stand, in version 2.
    offsets: Offsets<'a>,
}

/// The names of the fields of an object, those that a walk has not read yet.
enum Names<'a> {
    /// In version 1, the entries of its table, each of which tells where the vnode of its field stands too.
    Entries(Iter<'a, Field>),
    /// In version 2, those of its list of fields.
    Listed(Listed<'a>),
}

/// The names of a list of fields, those that a walk has not read yet.
enum Listed<'a> {
    /// Those that the list holds itself.
    Own {
        /// Where the last one ended in the text that they make.
        start: u32,
        /// Where each of the others ends there.
        ends:  Numbers<'a>,
        /// What is left of that text.
        text:  &'a str,
    },
    /// Those that it borrows: the length of each of them, and where it stands.
    Borrowed(Iter<'a, u8>, Numbers<'a>),
}

impl<'a> Listed<'a> {
    /// The next one, in `blob`, on a walk that may still read `unread`.
    #[inline(always)]
    fn next(&mut self, blob: &'a [u8], unread: &Unread<'a>) -> AdbResult<&'a str> {
        match self {
            Self::Own {
                start,
                ends,
                text,
            } => {
                let (name, left) = ends
                    .next()
                    .and_then(|end| {
                        let len = end.checked_sub(*start)?;
                        *start = end;

                        text.split_at_checked(len as usize)
                    })
                    .ok_or_else(truncated)?;
                *text = left;

                Ok(name)
            }
            Self::Borrowed(lens, offsets) => {
                let (len, at) = lens.next().zip(offsets.next()).ok_or_else(truncated)?;

                unread.name_apart(blob, at, usize::from(*len))
            }
        }
    }
}

/// The name of the next field of an object of version 1, and where its vnode stands, or `None` after the last one:
/// `entries` are those of its table, in `blob`, that the walk has not read yet.
#[inline(always)]
fn next_entry<'a>(
    blob: &'a [u8],
    entries: &mut Iter<'a, Field>,
    unread: &Unread<'a>,
) -> AdbResult<Option<(&'a str, u32)>> {
    let Some(entry) = entries.next() else {
        return Ok(None);
    };

    // The offset of the vnode ends the entry.
    let name = walk_name(blob, entry, unread)?;
    let off = read_u32(entry, size_of::<Field>() - size_of::<u32>())?;

    Ok(Some((name, off)))
}

impl<'a> Fields<'a, '_> {
    /// Opens the object, on a walk that takes its bytes out of those left to read,
    /// those of the names included, not those of its children.
    pub(crate) fn open(&mut self) -> AdbResult<()> {
        let (object, unread) = (self.object, self.unread);
        let tag = object.tag()?;
        if tag < SHORT_OBJECT {
            let table: &[Field] = object.table()?;
            unread.take(CONTAINER_LEN + size_of_val(table))?;

            self.left = table.len();
            self.names = Names::Entries(table.iter());

            return Ok(());
        }

        let widths = Widths::told_by(tag);
        let (fields, distances) = split_number(object.body(), widths.head).ok_or_else(truncated)?;

        let (count, (ends, text)) = if unread.last.at.get() == fields {
            (
                unread.last.count.get(),
                (unread.last.ends.get(), unread.last.text.get()),
            )
        } else {
            let list = FieldList::read(object.blob(), fields)?;
            if list.borrows {
                let (lens, offsets) = list.borrowed(object.blob())?;
                unread.take_borrowed(lens)?;
                self.names = Names::Listed(Listed::Borrowed(lens.iter(), offsets));

                return self.open_vnodes(distances, list.count, widths.each);
            }

            (list.count, unread.remember(object.blob(), fields, list)?)
        };

        unread.take_name(text.len() as u64)?;
        self.names = Names::Listed(Listed::Own {
            start: 0,
            ends,
            text,
        });

        self.open_vnodes(distances, count, widths.each)
    }

    /// Opens the vnodes of an object of version 2, which has `count` fields:
    /// `distances` begins with how far before it each of them stands, in `width` bytes.
    #[inline(always)]
    fn open_vnodes(&mut self, distances: &[u8], count: u32, width: usize) -> AdbResult<()> {
        let distances = Numbers::read(self.object.blob(), distances, count, width)?;
        self.unread.take(1 + count as usize * width)?;

        self.left = count as usize;
        self.offsets = Offsets::before(self.object, distances);

        Ok(())
    }

    /// The name of the next field, and where its vnode stands, or `None` after the last one.
    #[inline(always)]
    fn next_name(&mut self) -> AdbResult<Option<(&'a str, u32)>> {
        debug_assert_open(self.left);

        let blob = self.object.blob();
        let field = match &mut self.names {
            Names::Entries(entries) => next_entry(blob, entries, self.unread)?,
            Names::Listed(names) => match self.offsets.next() {
                Some(off) => Some((names.next(blob, self.unread)?, off)),
                None => None,
            },
        };
        self.left -= usize::from(field.is_some());

        Ok(field)
    }

    /// [`next_name`](Self::next_name), by a call, for the walks that the crate of a user compiles:
    /// in line, it would compile all this code again for each of its types.
    ///
    /// Nor is what reads version 1 in line there, short as it is: such a walk calls itself at each step down a value,
    /// and what is in line there takes its room of the stack once for each step.
    #[inline(never)]
    fn next_name_apart(&mut self) -> AdbResult<Option<(&'a str, u32)>> {
        self.next_name()
    }

    /// The next field, in line: for the walks that this crate makes.
    ///
    /// In a build that is not optimized, it is a call as any other. Such a walk calls itself at each step down a value:
    /// what is in line there takes its room of the stack once for each step.
    #[cfg_attr(not(debug_assertions), inline(always))]
    pub(crate) fn next_here(&mut self) -> Option<AdbResult<(&'a str, ArchivedNode<'a>)>> {
        let field = self.next_name().transpose()?;

        Some(field.and_then(|(name, off)| Ok((name, self.object.child(off)?))))
    }
}

impl<'a> Iterator for Fields<'a, '_> {
    type Item = AdbResult<(&'a str, ArchivedNode<'a>)>;

    #[inline(always)]
    fn next(&mut self) -> Option<Self::Item> {
        debug_assert_open(self.left);

        let field = self.next_name_apart().transpose()?;

        Some(field.and_then(|(name, off)| Ok((name, self.object.child(off)?))))
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.left, Some(self.left))
    }
}

impl ExactSizeIterator for Fields<'_, '_> {}

/// The children of a container that a walk goes through, those that it has not read yet.
enum Children<'a, 'u> {
    /// Those of a list.
    Elements(Elements<'a>),
    /// Those of an object.
    Fields(Fields<'a, 'u>),
}

impl<'a> Iterator for Children<'a, '_> {
    type Item = AdbResult<ArchivedNode<'a>>;

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Elements(elements) => elements.next(),
            Self::Fields(fields) => fields.next().map(|field| field.map(|(_, child)| child)),
        }
    }
}

impl<'a> ArchivedNode<'a> {
    /// The scalar of this vnode, a leaf, on a walk that takes its bytes out of `unread`.
    pub(crate) fn scalar(&self, unread: &Unread<'a>) -> AdbResult<Scalar> {
        unread.take(1)?;

        let (first, left) = self.bytes().split_first().ok_or_else(truncated)?;
        let mut left = Reader::new(left);
        let tag = if *first >= SHORT_LEAF {
            first & !SHORT_LEAF
        } else {
            left.u8()?
        };
        let scalar = Scalar::decode(tag, &mut left);
        unread.spend(left.position());

        scalar
    }

    /// Whether this vnode is a leaf that holds `scalar`, byte for byte, so that `-0.0` is not `0.0`, and a NaN is
    /// itself, on a walk that takes its bytes out of `unread`.
    /// The scalar is encoded into `scratch`, a buffer that the walk reuses from leaf to leaf.
    #[inline]
    pub(crate) fn holds_scalar(&self, scalar: &Scalar, unread: &Unread<'a>, scratch: &mut Vec<u8>) -> AdbResult<bool> {
        if self.kind()? != NodeKind::Leaf {
            return Ok(false);
        }

        scratch.clear();
        put_leaf(scratch, self.layout()?, scalar);

        // A leaf delimits itself: its bytes start with those of another one only when the two hold the same scalar.
        if !self.bytes().starts_with(scratch) {
            return Ok(false);
        }

        unread.take(scratch.len())?;

        Ok(true)
    }

    /// The elements of this vnode, a list, for a walk to [open](Elements::open).
    #[inline]
    pub(crate) fn elements(self) -> Elements<'a> {
        Elements {
            list:    self,
            left:    CLOSED,
            offsets: Offsets::NONE,
        }
    }

    /// The fields of this vnode, an object, for a walk that may still read `unread` to [open](Fields::open).
    #[inline]
    pub(crate) fn fields<'u>(self, unread: &'u Unread<'a>) -> Fields<'a, 'u> {
        Fields {
            object: self,
            unread,
            left: CLOSED,
            names: Names::Entries([].iter()),
            offsets: Offsets::NONE,
        }
    }

    /// Materialises this vnode's subtree into an owned [`Value`].
    pub(crate) fn to_value(self) -> AdbResult<Value> {
        self.value(&Unread::new(self.blob_len()))
    }

    /// [`to_value`](Self::to_value), on a walk that takes the bytes that it reads out of `unread`.
    ///
    /// It calls itself at each step down, through a function for each kind of container:
    /// one for both would take, at each step, the room on the stack that each of the two needs.
    pub(crate) fn value(self, unread: &Unread<'a>) -> AdbResult<Value> {
        match self.kind()? {
            NodeKind::Leaf => self.scalar(unread).map(Value::Leaf),
            NodeKind::List => self.list_value(unread),
            NodeKind::Object => self.object_value(unread),
        }
    }

    /// [`value`](Self::value), for a list.
    fn list_value(self, unread: &Unread<'a>) -> AdbResult<Value> {
        let mut elements = self.elements();
        elements.open(unread)?;

        let mut items = Vec::with_capacity(capacity::<Value>(elements.len()));
        for element in &mut elements {
            items.push(element?.value(unread)?);
        }

        Ok(Value::List(items))
    }

    /// [`value`](Self::value), for an object.
    fn object_value(self, unread: &Unread<'a>) -> AdbResult<Value> {
        let mut fields = self.fields(unread);
        fields.open()?;

        let mut map = BTreeMap::new();
        while let Some(field) = fields.next_here() {
            let (name, child) = field?;
            map.insert(name.to_string(), child.value(unread)?);
        }

        Ok(Value::Node(map))
    }

    /// Reads this vnode's subtree whole, for the failure of a walk over it: a sound one passes,
    /// even one that goes deeper than the database takes a value. It leaves the vnodes there, which no read reaches.
    ///
    /// It keeps the containers that it goes through in a list, rather than call itself at each step down:
    /// the read of a single field may run it, which takes no stack for the depth of the value.
    pub(crate) fn check(self) -> AdbResult<()> {
        let unread = Unread::new(self.blob_len());

        let mut open: Vec<Children<'_, '_>> = Vec::new();
        let mut node = self;
        loop {
            match node.kind()? {
                NodeKind::Leaf => drop(node.scalar(&unread)?),
                NodeKind::List => {
                    let mut elements = node.elements();
                    elements.open(&unread)?;
                    open.push(Children::Elements(elements));
                }
                NodeKind::Object => {
                    let mut fields = node.fields(&unread);
                    fields.open()?;
                    open.push(Children::Fields(fields));
                }
            }

            // The next vnode is the next child of the innermost container that has one left.
            node = loop {
                let Some(children) = open.last_mut() else {
                    return Ok(());
                };

                match children.next() {
                    Some(Err(AdbError::TooDeep {
                        ..
                    })) => {}
                    Some(child) => break child?,
                    None => drop(open.pop()),
                }
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use std::assert_matches;

    use super::*;
    use crate::codec::{
        encode,
        fields::{put_borrowed_names, put_own_names},
        layout::HEADER_LEN,
        ArchivedValue,
        Depth,
        Layout,
        NodeEncoder,
    };

    /// Asserts that each walk over the value of `blob` ends with an error, or that none does.
    #[track_caller]
    fn assert_walks(blob: &[u8], sound: bool) {
        let root = ArchivedValue::new(blob, Depth::default()).unwrap().root();

        for walked in [root.check(), root.to_value().map(drop)] {
            assert_eq!(walked.is_ok(), sound);
            assert_matches!(walked, Ok(()) | Err(AdbError::Corrupt(_)));
        }
    }

    #[test]
    fn a_walk_reads_no_vnode_twice() {
        for layout in Layout::ALL {
            // A list, then an object, each entry of which leads to the same text of a hundred bytes.
            for (times, sound) in [(1, true), (10, false)] {
                let names: Vec<String> = (0..times).map(|n| n.to_string()).collect();
                let text = |enc: &mut NodeEncoder| {
                    enc.begin()?;
                    enc.leaf(&Scalar::Str("x".repeat(100)))
                };

                let list = NodeEncoder::blob(layout, Depth::default(), |enc| {
                    let text = text(enc)?;

                    Ok(enc.list(&vec![text; times]))
                });

                let object = NodeEncoder::blob(layout, Depth::default(), |enc| {
                    let text = text(enc)?;
                    let fields: Vec<(&str, u32)> = names.iter().map(|name| (name.as_str(), text)).collect();

                    Ok(enc.object(&fields))
                });

                assert_walks(&list.unwrap(), sound);
                assert_walks(&object.unwrap(), sound);
            }

            // A list that leads twice to a list, which leads twice to another one, and so on:
            // the last one leads twice to a leaf, or nowhere.
            for leads in [true, false] {
                let lists = NodeEncoder::blob(layout, Depth::default(), |enc| {
                    for _ in 0..20 {
                        enc.begin()?;
                    }

                    let mut children = Vec::new();
                    if leads {
                        children = vec![enc.leaf(&Scalar::Null)?; 2];
                    }
                    for _ in 0..20 {
                        children = vec![enc.list(&children); 2];
                    }

                    Ok(children[0])
                });

                assert_walks(&lists.unwrap(), false);
            }
        }
    }

    #[test]
    fn a_walk_counts_each_byte_of_a_vnode_however_few_they_are() {
        // The names of the fields of an object, and the leaves that they lead to, take fewer bytes than it does.
        let names: Vec<String> = (b'0'..).take(60).map(|byte| char::from(byte).to_string()).collect();
        let leaf = |enc: &mut NodeEncoder| enc.leaf(&Scalar::Null);
        let object = |enc: &mut NodeEncoder| {
            enc.begin()?;
            let fields: AdbResult<Vec<(&str, u32)>> =
                names.iter().map(|name| Ok((name.as_str(), leaf(enc)?))).collect();

            Ok(enc.object(&fields?))
        };

        for layout in Layout::ALL {
            for (vnode, times) in [
                (&leaf as &dyn Fn(&mut NodeEncoder) -> AdbResult<u32>, 100),
                (&object, 3),
            ] {
                for (times, sound) in [(1, true), (times, false)] {
                    let list = NodeEncoder::blob(layout, Depth::default(), |enc| {
                        enc.begin()?;
                        let vnode = vnode(enc)?;

                        Ok(enc.list(&vec![vnode; times]))
                    });

                    assert_walks(&list.unwrap(), sound);
                }
            }
        }
    }

    #[test]
    fn a_walk_tells_how_many_children_are_left() {
        let leaves = vec![Value::Leaf(Scalar::Null); 3];
        let object = ["a", "b", "c"].map(String::from).into_iter().zip(leaves.clone());
        let (list, object) = (Value::List(leaves), Value::Node(object.collect()));

        for layout in Layout::ALL {
            let blob = encode(&list, layout, Depth::default()).unwrap();
            let unread = Unread::new(blob.len());
            let mut elements = ArchivedValue::new(&blob, Depth::default()).unwrap().root().elements();
            elements.open(&unread).unwrap();

            let blob = encode(&object, layout, Depth::default()).unwrap();
            let unread = Unread::new(blob.len());
            let mut fields = ArchivedValue::new(&blob, Depth::default())
                .unwrap()
                .root()
                .fields(&unread);
            fields.open().unwrap();

            for left in [3, 2, 1, 0] {
                assert_eq!((elements.len(), fields.len()), (left, left), "{layout:?}");
                assert_eq!(
                    (elements.next().is_some(), fields.next().is_some()),
                    (left > 0, left > 0)
                );
            }
            assert_eq!((elements.len(), fields.len()), (0, 0), "{layout:?}");
        }
    }

    /// A list of an object, then of `count` others, each of which has the same two fields, and a third one of its own:
    /// in version 2, their lists of fields borrow the names of the first one.
    fn objects(count: usize) -> Value {
        let object = |names: &[&str]| {
            let fields = names.iter().map(|name| (name.to_string(), Value::Leaf(Scalar::Null)));

            Value::Node(fields.collect())
        };

        let mut objects = vec![object(&["field_a", "field_b"])];
        objects.extend((0..count).map(|n| object(&["field_a", "field_b", &format!("own_{n:03}")])));

        Value::List(objects)
    }

    #[test]
    fn a_walk_reads_the_names_that_lists_borrow() {
        // More of them than a walk remembers.
        for count in [0, 1, 2, 3, 200] {
            let value = objects(count);

            for layout in Layout::ALL {
                let blob = encode(&value, layout, Depth::default()).unwrap();
                assert_walks(&blob, true);

                let read = ArchivedValue::new(&blob, Depth::default()).unwrap().root().to_value();
                assert!(read.unwrap() == value, "{layout:?}, {count} objects");
            }
        }
    }

    #[test]
    fn a_walk_refuses_a_name_that_is_no_text_wherever_it_stands() {
        let value = objects(100);

        for layout in Layout::ALL {
            let blob = encode(&value, layout, Depth::default()).unwrap();

            // A name that several lists have, then that of a single one, the first that borrows, the second, or the
            // last.
            for name in ["field_a", "field_b", "own_000", "own_001", "own_099"] {
                let at = blob
                    .windows(name.len())
                    .position(|bytes| bytes == name.as_bytes())
                    .unwrap();

                let mut blob = blob.to_vec();
                blob[at + 1] = 0xFF;
                assert_walks(&blob, false);
            }
        }
    }

    #[test]
    fn a_walk_reads_no_more_names_than_an_encoder_has_the_objects_share() {
        // A list of objects of one field, the name of which is long, and stands once, whatever their number is.
        let blob = |name: &str, borrows: bool, count: u32| {
            let mut blob = vec![Layout::V2.version(), 0, 0, 0, 0];
            let names = [name].into_iter();
            let fields = if borrows {
                blob.extend_from_slice(name.as_bytes());

                put_borrowed_names(&mut blob, names, &[HEADER_LEN as u32])
            } else {
                put_own_names(&mut blob, names, name.len())
            };

            let widths = Widths {
                head: size_of::<u32>(),
                each: size_of::<u32>(),
            };
            let mut objects = Vec::new();
            for _ in 0..count {
                blob.push(SHORT_LEAF);
                objects.push(blob.len() as u32);
                blob.push(SHORT_OBJECT | widths.bits());
                blob.extend([fields, 1].map(u32::to_be_bytes).as_flattened());
            }

            let root = blob.len() as u32;
            blob.push(SHORT_LIST | widths.bits());
            blob.extend_from_slice(&count.to_be_bytes());
            blob.extend(objects.into_iter().flat_map(|object| (root - object).to_be_bytes()));
            blob[1..HEADER_LEN].copy_from_slice(&root.to_be_bytes());

            blob
        };

        for (name, borrows) in [("x".repeat(1_000), false), ("x".repeat(255), true)] {
            assert_walks(&blob(&name, borrows, 10), true);
            assert_walks(&blob(&name, borrows, 1_000), false);

            // The encoder has as many objects share the name as a walk reads, and writes it again for the next ones.
            let object = Value::Node(BTreeMap::from([(name, Value::Leaf(Scalar::Null))]));
            let value = Value::List(vec![object; 1_000]);
            let blob = encode(&value, Layout::V2, Depth::default()).unwrap();
            assert_walks(&blob, true);
        }
    }

    /// The blob of a leaf in `depth` lists, one in the other, whatever the depth, laid out as `layout`.
    fn lists(layout: Layout, depth: usize) -> Vec<u8> {
        NodeEncoder::blob(layout, Depth::unlimited(), |enc| {
            for _ in 0..depth {
                enc.begin()?;
            }

            let innermost = enc.leaf(&Scalar::Null)?;

            Ok((0..depth).fold(innermost, |child, _| enc.list(&[child])))
        })
        .unwrap()
        .to_vec()
    }

    /// The byte that has the leaf which comes first in a blob hold a scalar of no type, and where it goes.
    fn no_scalar(layout: Layout) -> (usize, u8) {
        match layout {
            Layout::V1 => (HEADER_LEN + 1, 99),
            Layout::V2 => (HEADER_LEN, SHORT_LEAF | 99),
        }
    }

    #[test]
    fn a_check_leaves_the_vnodes_that_stand_too_deep_for_a_read() {
        let checked = |blob: &[u8], max| ArchivedValue::new(blob, Depth::root(max)).unwrap().root().check();

        for layout in Layout::ALL {
            // A sound value passes, though a walk that makes the whole of it is refused.
            let mut blob = lists(layout, 3);
            for max in [0, 1, 2] {
                let root = ArchivedValue::new(&blob, Depth::root(max)).unwrap().root();
                assert!(root.check().is_ok());
                assert_matches!(root.to_value(), Err(AdbError::TooDeep { max_depth }) if max_depth == max);
            }

            // The leaf, which stands first, past the header, holds a scalar of no type: no read goes there but at the
            // limit.
            let (at, byte) = no_scalar(layout);
            blob[at] = byte;
            assert!(checked(&blob, 2).is_ok());
            assert_matches!(checked(&blob, 3), Err(AdbError::Corrupt(_)));

            // The names of the deepest objects are read, though their fields are not:
            // here, all of them share their bytes.
            let shared = NodeEncoder::blob(layout, Depth::default(), |enc| {
                enc.begin()?;
                enc.begin()?;
                let leaf = enc.leaf(&Scalar::Null)?;
                let object = enc.object(&[(&"x".repeat(1_000), leaf)]);

                Ok(enc.list(&[object; 20]))
            })
            .unwrap();
            assert_matches!(checked(&shared, 1), Err(AdbError::Corrupt(_)));
        }
    }

    #[test]
    fn a_check_takes_no_more_stack_for_a_deeper_value() {
        // A walk that called itself at each step down would overflow the stack of the thread, whatever the build.
        for layout in Layout::ALL {
            let blob = lists(layout, 100_000);

            assert!(
                ArchivedValue::new(&blob, Depth::unlimited())
                    .unwrap()
                    .root()
                    .check()
                    .is_ok()
            );
        }
    }

    #[test]
    fn a_walk_ends_with_a_vnode_that_cannot_be_read() {
        let value = Value::Node(BTreeMap::from([(
            String::from("list"),
            Value::List(vec![Value::Leaf(Scalar::Bool(true)), Value::new_empty_list()]),
        )]));

        for layout in Layout::ALL {
            let blob = encode(&value, layout, Depth::default()).unwrap();
            assert_walks(&blob, true);

            // The leaf stands first, past the header: a vnode of no kind, then a scalar of no type.
            for (at, byte) in [(HEADER_LEN, 9), no_scalar(layout)] {
                let mut blob = blob.to_vec();
                blob[at] = byte;

                assert_walks(&blob, false);
            }
        }
    }
}
