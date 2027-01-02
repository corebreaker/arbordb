//! The lists of fields of a value of [version 2](super::layout::Layout::V2), which its objects share.
//!
//! A list of fields stands apart from the objects whose fields have its names. It goes in the order of the names,
//! as they do, and holds:
//!
//! - one byte, which tells how many bytes the last of its numbers take, whether it borrows its names, and whether it
//!   has more than [`FEW`] fields;
//! - how many fields there are: one byte, or a `u32` where there are more;
//! - a [print](Wanted::print) of each name, one byte long, where there are no more: a read looks for its own there, and
//!   compares the names of that print alone, one in nearly every case. In a longer list, most often that of a map, it
//!   looks for the name by halves;
//! - its names: where each of them ends in the text that they make, one after the other, then that text. One that
//!   borrows them, from lists that stand before it, holds the length of each, one byte long, then where it stands in
//!   the blob.

use std::cmp::Ordering;

use super::{
    bounds::{capacity, names_room, read_twice, room},
    numbers::{number_at, put_number, put_numbers, width_of, Numbers},
    read::{slice, text, truncated},
};

use crate::error::AdbResult;

/// How many fields a list has at most for it to hold the prints of their names, where the encoder writes it:
/// each list tells by itself whether it holds them, which a read goes by.
pub(super) const FEW: usize = 62;

/// The bits of the first byte of a list that tell, less one, how many bytes the last of its numbers take.
const WIDTH: u8 = 0x03;

/// The bit of the first byte of a list that tells that it borrows its names.
const BORROWS: u8 = 0x04;

/// The bit of the first byte of a list that tells that it has more than [`FEW`] fields, and so holds no print.
const MANY: u8 = 0x08;

/// A list of fields.
#[derive(Clone, Copy)]
pub(super) struct FieldList<'a> {
    /// How many there are.
    pub(super) count:   u32,
    /// Whether it borrows its names.
    pub(super) borrows: bool,
    /// How many bytes the last of its numbers take, those that tell where its names stand.
    width:              usize,
    /// The print of each of its names, or nothing where there are more than [`FEW`].
    prints:             &'a [u8],
    /// The bytes of the blob that follow.
    left:               &'a [u8],
}

impl<'a> FieldList<'a> {
    /// The one that stands at `at` in `blob`.
    #[inline(always)]
    pub(super) fn read(blob: &'a [u8], at: u32) -> AdbResult<Self> {
        let ([first, few], left) = blob
            .get(at as usize..)
            .and_then(<[u8]>::split_first_chunk)
            .ok_or_else(truncated)?;

        let borrows = first & BORROWS != 0;
        let width = usize::from(first & WIDTH) + 1;
        if first & MANY != 0 {
            let (count, left) = blob[at as usize + 1..].split_first_chunk().ok_or_else(truncated)?;
            let count = u32::from_be_bytes(*count);

            // The bytes that its numbers take are so as many as a `usize` holds, wherever they are counted.
            room(count, width, left)?;

            return Ok(Self {
                count,
                borrows,
                width,
                prints: &[],
                left,
            });
        }

        let (prints, left) = left.split_at_checked(usize::from(*few)).ok_or_else(truncated)?;

        Ok(Self {
            count: u32::from(*few),
            borrows,
            width,
            prints,
            left,
        })
    }

    /// The names of one that borrows them, for a walk: the length of each of them, and where it stands in `blob`.
    pub(super) fn borrowed(&self, blob: &'a [u8]) -> AdbResult<(&'a [u8], Numbers<'a>)> {
        let (lens, offsets) = self.left.split_at_checked(self.count as usize).ok_or_else(truncated)?;

        Ok((lens, Numbers::read(blob, offsets, self.count, self.width)?))
    }

    /// The names of one that holds them, for a walk: where each of them ends in the text that they make, and that text.
    pub(super) fn own(&self, blob: &'a [u8]) -> AdbResult<(Numbers<'a>, &'a str)> {
        let count = self.count as usize;
        let ends = Numbers::read(blob, self.left, self.count, self.width)?;
        let names = &self.left[count * self.width..];
        let len = match count.checked_sub(1) {
            Some(last) => number_at(self.left, self.width, last).ok_or_else(truncated)?,
            None => 0,
        };

        Ok((ends, text(names.get(..len as usize).ok_or_else(truncated)?)?))
    }

    /// Its names, in order, for a read of a single object.
    ///
    /// Those that it borrows may all be one long name: they take no more bytes than those of a whole value.
    pub(super) fn names(&self, blob: &'a [u8]) -> AdbResult<Vec<String>> {
        if self.borrows {
            let (lens, offsets) = self.borrowed(blob)?;
            let mut names = Vec::with_capacity(capacity::<String>(lens.len()));
            let mut left = names_room(blob.len());
            for (len, at) in lens.iter().zip(offsets) {
                left = left.checked_sub(u64::from(*len)).ok_or_else(read_twice)?;
                names.push(text(slice(blob, at as usize, usize::from(*len))?)?.to_string());
            }

            return Ok(names);
        }

        let (ends, mut left) = self.own(blob)?;
        let mut names = Vec::with_capacity(capacity::<String>(self.count as usize));
        let mut start = 0;
        for end in ends {
            let len = end.checked_sub(start).ok_or_else(truncated)?;
            let (name, next) = left.split_at_checked(len as usize).ok_or_else(truncated)?;
            names.push(name.to_string());
            (start, left) = (end, next);
        }

        Ok(names)
    }

    /// The bytes of the name of the field at `index`, one of them.
    #[inline(always)]
    pub(super) fn name(&self, blob: &'a [u8], index: usize) -> AdbResult<&'a [u8]> {
        if self.borrows {
            return self.borrowed_name(blob, index);
        }

        name_between(self.left, self.count as usize, self.width, index).ok_or_else(truncated)
    }

    /// [`name`](Self::name), in a list that borrows its names.
    #[inline]
    fn borrowed_name(&self, blob: &'a [u8], index: usize) -> AdbResult<&'a [u8]> {
        let (lens, offsets) = self.left.split_at_checked(self.count as usize).ok_or_else(truncated)?;
        let at = number_at(offsets, self.width, index).ok_or_else(truncated)?;

        slice(blob, at as usize, usize::from(lens[index]))
    }

    /// Whether `names` are its names, in order, and no other.
    #[inline]
    pub(super) fn has<'n>(&self, blob: &'a [u8], mut names: impl ExactSizeIterator<Item = &'n str>) -> bool {
        if self.count as usize != names.len() {
            return false;
        }

        if self.borrows {
            let Ok((lens, mut offsets)) = self.borrowed(blob) else {
                return false;
            };
            let mut lens = lens.iter();

            return names.all(|name| {
                let stored = lens.next().zip(offsets.next()).and_then(|(len, at)| {
                    blob.get(at as usize..)
                        .and_then(|stored| stored.get(..usize::from(*len)))
                });

                stored.is_some_and(|stored| same_name(stored, name.as_bytes()))
            });
        }

        // The text that they make is gone through once: each of them begins where the one before it ends.
        let Ok(mut ends) = Numbers::read(blob, self.left, self.count, self.width) else {
            return false;
        };
        let mut text = &self.left[self.count as usize * self.width..];
        let mut start = 0;

        names.all(|name| {
            let end = ends.next().unwrap_or_default();
            let len = end.wrapping_sub(start) as usize;
            start = end;

            match text.split_at_checked(len) {
                Some((stored, left)) if same_name(stored, name.as_bytes()) => {
                    text = left;

                    true
                }
                _ => false,
            }
        })
    }

    /// The offset of the text of its own names in `blob`.
    pub(super) fn text_at(&self, blob: &[u8]) -> u32 {
        (blob.len() - self.left.len() + self.count as usize * self.width) as u32
    }
}

/// The position of the field named `name` in the list of fields that stands at `at` in `blob`,
/// or `None` if it has none.
///
/// The bytes alone are compared, as in version 1: the names were texts when they were written.
///
/// It is the first name of the same print, in nearly every case: that one alone is compared in line.
/// [`find_apart`] takes all the others, which would fill the registers of the loop that goes down a value.
#[inline(always)]
pub(super) fn find_field(blob: &[u8], at: u32, name: &str) -> AdbResult<Option<usize>> {
    let ([first, count], left) = blob
        .get(at as usize..)
        .and_then(<[u8]>::split_first_chunk)
        .ok_or_else(truncated)?;

    if first & !WIDTH != 0 {
        return match first & !WIDTH {
            BORROWS => find_borrowed(blob, (usize::from(*count), usize::from(first & WIDTH) + 1), left, name),
            _ => find_apart(blob, at, name),
        };
    }

    let (count, width) = (usize::from(*count), usize::from(*first) + 1);
    let (prints, left) = left.split_at_checked(count).ok_or_else(truncated)?;
    let wanted = Wanted::new(name.as_bytes());
    let print = wanted.print();
    let Some(index) = prints.iter().position(|stored| *stored == print) else {
        return Ok(None);
    };

    let stored = name_between(left, count, width, index).ok_or_else(truncated)?;
    if !wanted.is(stored) {
        return find_apart(blob, at, name);
    }

    Ok(Some(index))
}

/// The name at `index` of a list of `count` fields which holds its own, where `left` follows their prints,
/// and each of its numbers takes `width` bytes. `None` where `left` is too short to hold it.
#[inline(always)]
fn name_between(left: &[u8], count: usize, width: usize, index: usize) -> Option<&[u8]> {
    let end = number_at(left, width, index)?;
    let start = match index.checked_sub(1) {
        Some(before) => number_at(left, width, before)?,
        None => 0,
    };

    left.get(count * width..)?.get(start as usize..end as usize)
}

/// [`find_field`], in a list that borrows its names, of `count` fields, each number of which takes `width` bytes:
/// `left` begins with their prints.
#[inline(never)]
fn find_borrowed(blob: &[u8], (count, width): (usize, usize), left: &[u8], name: &str) -> AdbResult<Option<usize>> {
    let (prints, left) = left.split_at_checked(count).ok_or_else(truncated)?;
    let (lens, offsets) = left.split_at_checked(count).ok_or_else(truncated)?;
    let wanted = Wanted::new(name.as_bytes());
    let print = wanted.print();

    for (index, (stored, len)) in prints.iter().zip(lens).enumerate() {
        if *stored != print || usize::from(*len) != name.len() {
            continue;
        }

        let at = number_at(offsets, width, index).ok_or_else(truncated)? as usize;
        let stored = blob
            .get(at..)
            .and_then(|stored| stored.get(..name.len()))
            .ok_or_else(truncated)?;
        if wanted.is(stored) {
            return Ok(Some(index));
        }
    }

    Ok(None)
}

/// [`find_field`], whatever the list.
///
/// It takes where the list stands, and reads it again:
/// to hand it the list would have each search write it to the stack.
#[inline(never)]
fn find_apart(blob: &[u8], at: u32, name: &str) -> AdbResult<Option<usize>> {
    let list = FieldList::read(blob, at)?;
    if !list.prints.is_empty() {
        let name = Wanted::new(name.as_bytes());
        let print = name.print();
        for (index, stored) in list.prints.iter().enumerate() {
            if *stored == print && name.is(list.name(blob, index)?) {
                return Ok(Some(index));
            }
        }

        return Ok(None);
    }

    let (mut from, mut to) = (0, list.count as usize);
    while from < to {
        let middle = usize::midpoint(from, to);
        match order(list.name(blob, middle)?, name.as_bytes()) {
            Ordering::Less => from = middle + 1,
            Ordering::Greater => to = middle,
            Ordering::Equal => return Ok(Some(middle)),
        }
    }

    Ok(None)
}

/// How `stored`, a name, goes before or after `name`: most often, their first 8 bytes tell.
#[inline(always)]
fn order(stored: &[u8], name: &[u8]) -> Ordering {
    match (stored.first_chunk(), name.first_chunk()) {
        (Some(one), Some(other)) if one != other => u64::from_be_bytes(*one).cmp(&u64::from_be_bytes(*other)),
        _ => stored.cmp(name),
    }
}

/// The first 8 bytes of `name`, and its last 8: all of them, in a name of 16 at most.
/// Those of a name of fewer than 8 bytes begin, and end, closer to each other.
#[inline(always)]
pub(super) fn words_of(name: &[u8]) -> (u64, u64) {
    if let (Some(first), Some(last)) = (name.first_chunk(), name.last_chunk()) {
        (u64::from_le_bytes(*first), u64::from_le_bytes(*last))
    } else if let (Some(first), Some(last)) = (name.first_chunk(), name.last_chunk()) {
        (u32::from_le_bytes(*first).into(), u32::from_le_bytes(*last).into())
    } else if let (Some(first), Some(last)) = (name.first(), name.last()) {
        (
            u16::from_le_bytes([*first, name[name.len() / 2]]).into(),
            (*last).into(),
        )
    } else {
        (0, 0)
    }
}

/// Whether `stored` and `name` are the same name.
#[inline(always)]
pub(super) fn same_name(stored: &[u8], name: &[u8]) -> bool {
    Wanted::new(name).is(stored)
}

/// A name to look for.
///
/// It is compared in line, by two words: a call for each name that is compared would take longer than all the rest.
#[derive(Clone, Copy)]
struct Wanted<'n> {
    /// The name.
    name:  &'n [u8],
    /// Its first bytes, and its last ones ([`words_of`]).
    words: (u64, u64),
}

impl<'n> Wanted<'n> {
    /// The one that `name` is.
    #[inline(always)]
    fn new(name: &'n [u8]) -> Self {
        Self {
            name,
            words: words_of(name),
        }
    }

    /// Whether `stored` is this name.
    #[inline(always)]
    fn is(&self, stored: &[u8]) -> bool {
        stored.len() == self.name.len()
            && words_of(stored) == self.words
            && (stored.len() <= 2 * size_of::<u64>() || stored == self.name)
    }

    /// What tells it, in one byte, from most of the others.
    ///
    /// The values that are stored hold it: it must never change.
    #[inline(always)]
    fn print(&self) -> u8 {
        let (first, last) = self.words;
        let word = first ^ last.rotate_left(29) ^ self.name.len() as u64;

        (word.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 56) as u8
    }
}

/// Appends what a list begins with, up to the prints of its names, which are `names`, in order.
/// Its last numbers take `width` bytes each.
fn put_head<'n>(buf: &mut Vec<u8>, kind: u8, names: impl ExactSizeIterator<Item = &'n str>, width: usize) {
    let count = names.len();
    let first = kind | (width - 1) as u8;
    if count > FEW {
        buf.push(first | MANY);
        put_number(buf, count as u32, size_of::<u32>());

        return;
    }

    buf.extend_from_slice(&[first, count as u8]);
    buf.extend(names.map(|name| Wanted::new(name.as_bytes()).print()));
}

/// Appends a list of fields whose names are `names`, in order, each of which it holds itself, and returns its offset.
/// They take `bytes` bytes, all together: the blob ends with them.
pub(super) fn put_own_names<'n>(
    buf: &mut Vec<u8>,
    names: impl ExactSizeIterator<Item = &'n str> + Clone,
    bytes: usize,
) -> u32 {
    let at = buf.len() as u32;

    let width = width_of(bytes as u32);
    put_head(buf, 0, names.clone(), width);

    let mut end = 0;
    let ends = names.clone().map(|name| {
        end += name.len() as u32;

        end
    });
    put_numbers(buf, width, ends);

    buf.reserve(bytes);
    names.for_each(|name| buf.extend_from_slice(name.as_bytes()));

    at
}

/// Appends a list of fields whose names are `names`, in order, which stand at the offsets `offsets`,
/// and returns its offset. Each of them takes 255 bytes at most.
pub(super) fn put_borrowed_names<'n>(
    buf: &mut Vec<u8>,
    names: impl ExactSizeIterator<Item = &'n str> + Clone,
    offsets: &[u32],
) -> u32 {
    let at = buf.len() as u32;

    let width = width_of(offsets.iter().copied().max().unwrap_or_default());
    put_head(buf, BORROWS, names.clone(), width);
    buf.extend(names.map(|name| name.len() as u8));
    put_numbers(buf, width, offsets.iter().copied());

    at
}

#[cfg(test)]
mod tests {
    use std::assert_matches;

    use super::*;
    use crate::{codec::layout::HEADER_LEN, error::AdbError};

    /// A blob that holds a list of fields, and where the list stands.
    type Stored = (Vec<u8>, u32);

    /// A list that holds `names` itself.
    fn owning(names: &[&str]) -> Stored {
        let mut blob = vec![0xEE; HEADER_LEN];
        let bytes = names.iter().map(|name| name.len()).sum();
        let at = put_own_names(&mut blob, names.iter().copied(), bytes);

        (blob, at)
    }

    /// A list that borrows `names`, each of which stands before it.
    fn borrowing(names: &[&str]) -> Stored {
        let mut blob = vec![0xEE; HEADER_LEN];
        let offsets: Vec<u32> = names
            .iter()
            .map(|name| {
                let at = blob.len() as u32;
                blob.extend_from_slice(name.as_bytes());

                at
            })
            .collect();
        let at = put_borrowed_names(&mut blob, names.iter().copied(), &offsets);

        (blob, at)
    }

    /// What tells `name` in a list.
    fn print(name: &str) -> u8 {
        Wanted::new(name.as_bytes()).print()
    }

    /// Asserts that the list `stored` holds `names`, in order, each of which a read finds at its place,
    /// and none of `missing`.
    #[track_caller]
    fn assert_holds((blob, at): &Stored, names: &[&str], missing: &[&str]) {
        let list = FieldList::read(blob, *at).unwrap();
        assert_eq!(list.count as usize, names.len());
        assert_eq!(list.names(blob).unwrap(), names);
        assert!(list.has(blob, names.iter().copied()));

        for (index, name) in names.iter().enumerate() {
            assert_eq!(list.name(blob, index).unwrap(), name.as_bytes());
            assert_eq!(find_field(blob, *at, name).unwrap(), Some(index), "{name}");
        }

        for name in missing {
            assert_eq!(find_field(blob, *at, name).unwrap(), None, "{name}");
        }
    }

    #[test]
    fn a_read_finds_each_name_of_a_list_at_its_place_and_no_other_one() {
        // As many as a list of a single byte of count holds, and more; of each length, past the words that a read
        // compares, and past what one byte tells; and names that all begin alike, past their first word.
        let of_each_length = |n: usize| format!("{n:04}{}", "x".repeat(n % 40));
        let alike = |n: usize| format!("the_name_{n:04}");
        for count in [0, 1, 2, FEW, FEW + 1, 1_000] {
            for (name, missing) in [
                (
                    &of_each_length as &dyn Fn(usize) -> String,
                    &["", "0", "0000x", "0001", "0001y", "0039", "1000", "é"][..],
                ),
                (
                    &alike,
                    &["", "the_name", "the_name_", "the_name_0000x", "the_name_1000"],
                ),
            ] {
                let names: Vec<String> = (0..count).map(name).collect();
                let names: Vec<&str> = names.iter().map(String::as_str).collect();

                assert_holds(&owning(&names), &names, missing);
                assert_holds(&borrowing(&names), &names, missing);
            }
        }

        let long = "x".repeat(70_000);
        assert_holds(&owning(&["", "a", &long]), &["", "a", &long], &["b", &long[1..]]);
    }

    #[test]
    fn a_list_tells_how_many_fields_it_has_in_one_byte_or_in_four() {
        let names: Vec<String> = (0..63).map(|n| format!("{n:02}")).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();

        // The values that are stored hold these bytes: they must never change.
        for ((blob, at), head) in [
            (owning(&names[..62]), &[0, 62][..]),
            (owning(&names), &[8, 0, 0, 0, 63]),
            (borrowing(&names[..62]), &[4, 62]),
            (borrowing(&names), &[12, 0, 0, 0, 63]),
        ] {
            assert!(blob[at as usize..].starts_with(head), "{head:?}");
        }

        // A read goes by them, even where an encoder would have written a list of as many fields in the other form.
        let few = [&[8, 0, 0, 0, 3, 1, 2, 3][..], b"abc"].concat();
        assert_holds(
            &([&[0xEE; HEADER_LEN][..], &few].concat(), HEADER_LEN as u32),
            &["a", "b", "c"],
            &["", "d"],
        );
    }

    #[test]
    fn a_name_is_told_from_any_other_that_differs_by_one_byte() {
        for len in 0..40 {
            let name: Vec<u8> = (0..len).map(|n| b'a' + n % 26).collect();
            assert!(same_name(&name, &name));

            for at in 0..name.len() {
                let mut other = name.clone();
                other[at] ^= 1;
                assert!(!same_name(&other, &name), "the byte at {at} of {len}");

                other.remove(at);
                assert!(!same_name(&other, &name), "one byte less than {len}");
                assert!(!same_name(&name, &other), "one byte more than {}", len - 1);
            }
        }
    }

    #[test]
    fn a_read_tells_apart_two_names_of_one_print() {
        let mut same: Vec<String> = (0..10_000)
            .map(|n| n.to_string())
            .filter(|name| print(name) == print("0"))
            .collect();
        same.sort_unstable();
        let same: Vec<&str> = same.iter().map(String::as_str).collect();
        assert!(same.len() > 20);

        let (names, missing) = same.split_at(20);
        assert_holds(&owning(names), names, missing);
        assert_holds(&borrowing(names), names, missing);

        // Nor does it take a name for one that it begins, or that begins it.
        let mut pairs = 0;
        for name in (0..10_000).map(|n| n.to_string()) {
            for begins in (0..name.len()).map(|len| &name[..len]) {
                if print(begins) != print(&name) {
                    continue;
                }

                for (held, missing) in [(name.as_str(), begins), (begins, &name)] {
                    assert_holds(&owning(&[held]), &[held], &[missing]);
                    assert_holds(&borrowing(&[held]), &[held], &[missing]);
                }
                pairs += 1;
            }
        }
        assert!(pairs > 20);
    }

    #[test]
    fn the_print_of_a_name_never_changes() {
        // The values that are stored hold them.
        for (name, expected) in [
            ("", 0),
            ("a", 129),
            ("id", 131),
            ("age", 202),
            ("name", 44),
            ("field_a", 85),
            ("quantity", 109),
            ("unit_price", 98),
            ("sixteen_letters_", 61),
            ("seventeen_letters", 79),
            ("été", 151),
        ] {
            assert_eq!(print(name), expected, "{name}");
        }
    }

    #[test]
    fn a_list_has_the_names_that_it_holds_in_order_and_no_others() {
        let names = ["age", "email", "name"];

        for (blob, at) in [owning(&names), borrowing(&names)] {
            let list = FieldList::read(&blob, at).unwrap();

            for other in [
                &["age", "email"][..],
                &["age", "email", "name", "tags"],
                &["age", "email", "nama"],
                &["age", "emailn", "ame"],
                &["age", "name", "email"],
                &["", "age", "email"],
                &[],
            ] {
                assert!(!list.has(&blob, other.iter().copied()), "{other:?}");
            }
        }
    }

    #[test]
    fn a_list_that_is_cut_short_is_corrupted() {
        let names: Vec<String> = (0..FEW + 1).map(|n| format!("name_{n:02}")).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();

        for names in [&names[..3], &names] {
            let last = names.last().unwrap();

            for (blob, at) in [owning(names), borrowing(names)] {
                for len in 0..blob.len() {
                    let blob = &blob[..len];

                    assert_matches!(find_field(blob, at, last), Err(AdbError::Corrupt(_)), "{len}");
                    assert_matches!(
                        FieldList::read(blob, at).and_then(|list| list.names(blob)),
                        Err(AdbError::Corrupt(_)),
                        "{len}"
                    );

                    let has = FieldList::read(blob, at).is_ok_and(|list| list.has(blob, names.iter().copied()));
                    assert!(!has, "{len}");
                }
            }
        }

        // One that tells more fields than its bytes have numbers for is refused before anything else is read of it:
        // these numbers would take more bytes than a `usize` of 32 bits counts.
        let blob = |count: u32| [&[MANY | 3][..], &count.to_be_bytes(), &[0; 15]].concat();
        assert_eq!(FieldList::read(&blob(3), 0).unwrap().count, 3);
        for count in [4, 1 << 30, u32::MAX] {
            let refused = FieldList::read(&blob(count), 0).map(drop);

            assert_matches!(refused, Err(AdbError::Corrupt(_)), "{count}");
        }
    }

    #[test]
    fn a_list_makes_no_more_names_than_a_value_has_bytes_for() {
        // Each of them is the same one, which stands once.
        let name = "x".repeat(255);
        let list = |count: usize| {
            let mut blob = vec![0xEE; HEADER_LEN];
            blob.extend_from_slice(name.as_bytes());
            let names = vec![name.as_str(); count];
            let at = put_borrowed_names(&mut blob, names.into_iter(), &vec![HEADER_LEN as u32; count]);

            FieldList::read(&blob, at).unwrap().names(&blob)
        };

        assert_eq!(list(10).unwrap().len(), 10);
        assert_matches!(list(1_000), Err(AdbError::Corrupt(_)));
    }
}
