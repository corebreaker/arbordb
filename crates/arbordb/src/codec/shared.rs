//! [`SharedNames`] - the names that a value of [version 2](super::layout::Layout::V2) holds so far,
//! for the objects that come next to share.
//!
//! An object whose fields have the names of an earlier one takes the same list of fields, whatever wrote the two:
//! a struct, a map, a dynamic value. Any other writes a list of its own, which borrows the names that stand already
//! where they take more bytes than what tells where they stand.
//!
//! What is shared depends on the names alone, and on the order in which the objects come,
//! so that two values which hold the same are stored as the same bytes.

use std::{mem::replace, ptr};

use smallvec::SmallVec;

use super::{
    bounds::names_room,
    fields::{put_borrowed_names, put_own_names, same_name, words_of, FieldList, FEW},
    numbers::width_of,
};

/// How many lists of fields an object is compared with, before it is looked for among all of them.
const RECENT: usize = 4;

/// The names that a value holds so far, and the lists of fields that they make.
#[derive(Default)]
pub(super) struct SharedNames {
    /// The last lists of fields that an object took anew, no two of which have the same names:
    /// most often, the next object has one of them, since the structs that a value is made of come in turn.
    recent: [RecentList; RECENT],
    /// Which one of them the next one takes the place of.
    oldest: usize,
    /// All of them, once there are two lists: many values hold a single one.
    known:  Option<Known>,
    /// How many bytes the names of the objects take so far, each of them counted for each object that has it.
    used:   u64,
}

/// One of the last lists of fields that an object took anew.
#[derive(Clone, Copy, Default)]
struct RecentList {
    /// Where it stands, or 0 for none: the header of the blob stands there.
    at:      u32,
    /// How many bytes its names take.
    bytes:   usize,
    /// What tells its names from most others ([`glimpse`]).
    glimpse: u64,
    /// Its names, where a type declares them:
    /// no other names have their address, which tells them without a look at any.
    names:   Option<&'static [&'static str]>,
}

impl SharedNames {
    /// The offset of the list of fields whose names are `names`, in order, for an object that comes next in `buf`:
    /// one that stands there already, or a new one.
    ///
    /// An object that would take the names past what the bytes written so far have [room](names_room) for shares none:
    /// a walk over the value refuses a name there (see [`Unread`](super::Unread)).
    #[inline]
    pub(super) fn fields<'n>(
        &mut self,
        buf: &mut Vec<u8>,
        names: impl ExactSizeIterator<Item = &'n str> + Clone,
    ) -> u32 {
        let glimpse = glimpse(names.clone());
        let found = self
            .recent
            .iter()
            .find(|list| list.glimpse == glimpse && list.at != 0 && holds(buf, list.at, names.clone()));

        if let Some(list) = found
            && self.shares(buf, list.bytes)
        {
            let at = list.at;
            self.used += list.bytes as u64;

            return at;
        }

        self.other_fields(buf, names, glimpse)
    }

    /// [`fields`](Self::fields), for an object whose names are those that a type declares:
    /// it returns what that one would, most often without a look at any name.
    #[inline]
    pub(super) fn declared_fields(&mut self, buf: &mut Vec<u8>, names: &'static [&'static str]) -> u32 {
        let found = self
            .recent
            .iter()
            .find(|list| list.names.is_some_and(|declared| ptr::eq(declared, names)));

        if let Some(list) = found
            && self.shares(buf, list.bytes)
        {
            let at = list.at;
            self.used += list.bytes as u64;

            return at;
        }

        // The list that it takes is one of the last ones from then on.
        let at = self.fields(buf, names.iter().copied());
        for list in self.recent.iter_mut().filter(|list| list.at == at) {
            list.names = Some(names);
        }

        at
    }

    /// Whether an object whose names take `bytes` bytes may share them, where it comes next in `buf`.
    #[inline]
    fn shares(&self, buf: &[u8], bytes: usize) -> bool {
        self.used + bytes as u64 <= names_room(buf.len())
    }

    /// [`fields`](Self::fields), for an object whose fields are not those of one of the last lists,
    /// and whose names have the glimpse `glimpse`.
    fn other_fields<'n>(
        &mut self,
        buf: &mut Vec<u8>,
        names: impl ExactSizeIterator<Item = &'n str> + Clone,
        glimpse: u64,
    ) -> u32 {
        let bytes = names.clone().map(str::len).sum();
        let shares = self.shares(buf, bytes);
        self.used += bytes as u64;

        if !shares {
            // The list that it takes is a new one, even where one of these has the same names.
            self.recent = Default::default();
            self.oldest = 0;
        }

        let at = match (self.recent[0].at, &mut self.known) {
            (0, None) => put_own_names(buf, names, bytes),
            (_, Some(known)) => known.fields(buf, names, bytes, shares),
            (first, known) => known.insert(Known::of(buf, first)).fields(buf, names, bytes, shares),
        };

        self.recent[self.oldest] = RecentList {
            at,
            bytes,
            glimpse,
            names: None,
        };
        self.oldest = (self.oldest + 1) % RECENT;

        at
    }
}

/// What tells `names` from most others, with a look at the first one alone.
#[inline]
fn glimpse<'n>(mut names: impl ExactSizeIterator<Item = &'n str>) -> u64 {
    let count = names.len() as u64;
    let (first, last) = names.next().map(|name| words_of(name.as_bytes())).unwrap_or_default();

    first ^ last.rotate_left(29) ^ count
}

/// Whether the list of fields that stands at `at` in `buf`, which holds one there, has the names `names`, and no other.
#[inline]
fn holds<'n>(buf: &[u8], at: u32, names: impl ExactSizeIterator<Item = &'n str>) -> bool {
    FieldList::read(buf, at).is_ok_and(|list| list.has(buf, names))
}

/// Where the names and the lists of fields of a value stand.
struct Known {
    /// All of them, each by its fingerprint. Whoever takes one looks at the bytes there.
    ///
    /// The names of an object of more than [`FEW`] fields are left out: such an object is most often a map,
    /// whose keys are data, few of which stand elsewhere in the value.
    places: Places,
}

impl Known {
    /// Those of a value that holds one list of fields, which stands at `first` in `buf`, and holds its own names.
    fn of(buf: &[u8], first: u32) -> Self {
        let mut known = Self {
            places: Places::default(),
        };
        let Ok(list) = FieldList::read(buf, first) else {
            // no-coverage:start — the encoder wrote this list itself
            return known;
            // no-coverage:stop
        };

        let names = (0..list.count as usize).map(|index| list.name(buf, index).unwrap_or_default());
        if names.len() <= FEW {
            let mut at = list.text_at(buf);
            for name in names.clone() {
                known.places.insert(fingerprint(name), at);
                at += name.len() as u32;
            }
        }

        known.places.insert(fingerprint_of_all(names), first);

        known
    }

    /// The offset of the list of fields whose names are `names`, which take `bytes` bytes, in `buf`,
    /// a new one if there is none, or if the object does not [share](SharedNames::shares) its names.
    fn fields<'n>(
        &mut self,
        buf: &mut Vec<u8>,
        names: impl ExactSizeIterator<Item = &'n str> + Clone,
        bytes: usize,
        shares: bool,
    ) -> u32 {
        let print = fingerprint_of_all(names.clone().map(str::as_bytes));
        if shares
            && let Some(fields) = self.places.get(print)
            && holds(buf, fields, names.clone())
        {
            return fields;
        }

        let fields = if names.len() <= FEW {
            self.few_fields(buf, names, bytes, shares)
        } else {
            put_own_names(buf, names, bytes)
        };
        self.places.insert(print, fields);

        fields
    }

    /// Appends a list of fields whose names are `names`, which take `bytes` bytes, to `buf`, and returns its offset:
    /// it borrows those that stand there already, where that takes fewer bytes.
    fn few_fields<'n>(
        &mut self,
        buf: &mut Vec<u8>,
        names: impl ExactSizeIterator<Item = &'n str> + Clone,
        bytes: usize,
        shares: bool,
    ) -> u32 {
        let prints: SmallVec<u32, 16> = names.clone().map(|name| fingerprint(name.as_bytes())).collect();
        if let Some(mut offsets) = self.borrowed(buf, names.clone(), &prints, shares) {
            // The names that are new stand before the list.
            for ((name, at), print) in names.clone().zip(&mut offsets).zip(&prints) {
                if *at == 0 {
                    *at = buf.len() as u32;
                    buf.extend_from_slice(name.as_bytes());
                    self.places.insert(*print, *at);
                }
            }

            return put_borrowed_names(buf, names, &offsets);
        }

        let fields = put_own_names(buf, names.clone(), bytes);
        let mut at = (buf.len() - bytes) as u32;
        for (name, print) in names.zip(&prints) {
            self.places.insert(*print, at);
            at += name.len() as u32;
        }

        fields
    }

    /// Where each of `names` stands in `buf`, or 0 for one that does not, for a list that borrows them:
    /// `None` where a list that holds them all takes no more bytes, or where a name is too long to be borrowed.
    fn borrowed<'n>(
        &self,
        buf: &[u8],
        names: impl ExactSizeIterator<Item = &'n str>,
        prints: &[u32],
        shares: bool,
    ) -> Option<SmallVec<u32, 16>> {
        if !shares {
            return None;
        }

        let mut spared = 0;
        let mut offsets = SmallVec::new();
        for (name, print) in names.zip(prints) {
            let name = name.as_bytes();
            if name.len() > usize::from(u8::MAX) {
                return None;
            }

            let stands = self.places.get(*print).filter(|at| {
                let stored = buf.get(*at as usize..).and_then(|stored| stored.get(..name.len()));

                stored.is_some_and(|stored| same_name(stored, name))
            });
            if stands.is_some() {
                spared += name.len();
            }

            offsets.push(stands.unwrap_or_default());
        }

        // A list that borrows its names tells their lengths, and where each of them stands in the whole blob.
        (spared > prints.len() * width_of(buf.len() as u32)).then_some(offsets)
    }
}

/// Where some parts of a blob stand, each of which a fingerprint tells from nearly any other.
///
/// A part is looked for in a few places alone, from the one that its fingerprint tells on:
/// so no choice of names, which may be data, makes a store slow.
/// Where others take them all, it takes the place of the first, which no object shares any more.
struct Places {
    /// A power of two of them, each of which holds a fingerprint and an offset:
    /// 0 in one that is free, since the header of the blob stands there.
    places: SmallVec<(u32, u32), 32>,
    /// How many are taken.
    taken:  usize,
}

impl Places {
    /// How many places a part is looked for in.
    const CLOSE: usize = 8;

    /// The places where the part of fingerprint `print` may stand.
    #[inline]
    fn close(&self, print: u32) -> impl Iterator<Item = usize> + use<> {
        let mask = self.places.len() - 1;

        (0..Self::CLOSE).map(move |step| (print as usize).wrapping_add(step) & mask)
    }

    /// The offset of the part of fingerprint `print`, if it is there.
    #[inline]
    fn get(&self, print: u32) -> Option<u32> {
        for place in self.close(print) {
            let (found, at) = self.places[place];
            if at == 0 {
                return None;
            }

            if found == print {
                return Some(at);
            }
        }

        None
    }

    /// Notes that the part of fingerprint `print` stands at `at`, rather than where it stood before.
    #[inline]
    fn insert(&mut self, print: u32, at: u32) {
        if 2 * self.taken >= self.places.len() {
            self.grow();
        }

        let first = print as usize & (self.places.len() - 1);
        let place = self
            .close(print)
            .find(|place| {
                let (found, at) = self.places[*place];

                at == 0 || found == print
            })
            .unwrap_or(first);

        self.taken += usize::from(self.places[place].1 == 0);
        self.places[place] = (print, at);
    }

    /// Takes twice as many places.
    #[cold]
    fn grow(&mut self) {
        let mut places = SmallVec::new();
        places.resize(2 * self.places.len(), (0, 0));
        let places = replace(&mut self.places, places);

        self.taken = 0;
        for (print, at) in places {
            if at != 0 {
                self.insert(print, at);
            }
        }
    }
}

impl Default for Places {
    fn default() -> Self {
        Self {
            places: SmallVec::from([(0, 0); 32]),
            taken:  0,
        }
    }
}

/// The bit of a fingerprint that tells a list of fields from a name.
///
/// A name may be data, and hold the bytes of a list whose prints lead to none of its fields:
/// an object that took such a name for its list would lose them.
const LIST: u32 = 1 << 31;

/// What tells `name` from nearly any other one, and from any list of fields.
/// It is the same in each process, as the bytes of a value must be.
#[inline]
fn fingerprint(name: &[u8]) -> u32 {
    (mixed_name(0, name) >> u32::BITS) as u32 & !LIST
}

/// What tells the list of fields whose names are `names`, in order, from nearly any other one, and from any name.
#[inline]
fn fingerprint_of_all<'n>(names: impl ExactSizeIterator<Item = &'n [u8]>) -> u32 {
    let count = names.len() as u64;

    (names.fold(count, mixed_name) >> u32::BITS) as u32 | LIST
}

/// `print`, once each byte of `name` is mixed into it.
#[inline]
fn mixed_name(print: u64, name: &[u8]) -> u64 {
    // The length takes a byte that a short name leaves free:
    // added to the last one of its own, it would give `id` the fingerprint of `idc`.
    let (first, last) = words_of(name);
    let len = (name.len() as u64) << (u64::BITS - u8::BITS);
    let print = mixed(print ^ first, last ^ len);

    // The words between the first and the last, in a long name.
    match name.get(size_of::<u64>()..) {
        Some(left) if left.len() > size_of::<u64>() => {
            let (words, _) = left.as_chunks();

            words
                .iter()
                .fold(print, |print, word| mixed(print, u64::from_le_bytes(*word)))
        }
        _ => print,
    }
}

/// `print`, once `word` is mixed into it: each bit of the product of the two depends on most of theirs.
#[inline]
fn mixed(print: u64, word: u64) -> u64 {
    let product = u128::from(print ^ 0x9E37_79B9_7F4A_7C15) * u128::from(word ^ 0xD6E8_FEB8_6659_FD93);

    product as u64 ^ (product >> u64::BITS) as u64
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;
    use crate::codec::{bounds::NAME_TIMES, fields::find_field, layout::HEADER_LEN, Layout};

    /// What writes a value of version 2 holds: its bytes, and the names in them.
    struct Written {
        /// The bytes.
        buf:   Vec<u8>,
        /// The names.
        names: SharedNames,
    }

    impl Written {
        /// Those of a value of which nothing is written but the header, which does not tell the root yet.
        fn new() -> Self {
            let mut buf = vec![0; HEADER_LEN];
            buf[0] = Layout::V2.version();

            Self {
                buf,
                names: SharedNames::default(),
            }
        }

        /// The list of fields of an object whose fields are `names`, which comes next.
        #[track_caller]
        fn list(&mut self, names: &[&str]) -> u32 {
            let at = self.names.fields(&mut self.buf, names.iter().copied());
            self.assert_holds(at, names);

            at
        }

        /// The list of fields of an object whose type declares `names`, which comes next.
        #[track_caller]
        fn declared(&mut self, names: &'static [&'static str]) -> u32 {
            let at = self.names.declared_fields(&mut self.buf, names);
            self.assert_holds(at, names);

            at
        }

        /// Asserts that the list at `at`, past the header, holds `names`, each of which a read finds there.
        #[track_caller]
        fn assert_holds(&self, at: u32, names: &[&str]) {
            assert!(at as usize >= HEADER_LEN);

            let list = FieldList::read(&self.buf, at).unwrap();
            assert_eq!(list.names(&self.buf).unwrap(), names);

            for (index, name) in names.iter().enumerate() {
                assert_eq!(find_field(&self.buf, at, name).unwrap(), Some(index), "{name}");
            }
        }

        /// How many times `name` stands in the bytes.
        fn times(&self, name: &str) -> usize {
            self.buf
                .windows(name.len())
                .filter(|stored| *stored == name.as_bytes())
                .count()
        }

        /// Whether the list at `at` borrows its names.
        fn borrows(&self, at: u32) -> bool {
            FieldList::read(&self.buf, at).unwrap().borrows
        }
    }

    #[test]
    fn the_objects_of_the_same_names_share_one_list() {
        let mut value = Written::new();
        let pair = value.list(&["field_a", "field_b"]);
        let user = value.list(&["age", "name"]);
        let empty = value.list(&[]);
        let len = value.buf.len();

        for _ in 0..3 {
            assert_eq!(value.list(&["age", "name"]), user);
            assert_eq!(value.list(&["field_a", "field_b"]), pair);
            assert_eq!(value.list(&[]), empty);
        }
        assert_eq!(value.buf.len(), len);

        // A part of the names, more of them, or others, which begin alike or make the same text, make another list.
        for other in [
            &["age"][..],
            &["age", "name", "tags"],
            &["age", "nick"],
            &["ag", "ename"],
            &["agen", "ame"],
        ] {
            let list = value.list(other);

            assert!(![pair, user, empty].contains(&list), "{other:?}");
            assert_eq!(value.list(other), list);
        }

        // An object with no field has a list as well where it comes first, when none stands there yet.
        let mut value = Written::new();
        let empty = value.list(&[]);
        assert_eq!(value.list(&[]), empty);
    }

    #[test]
    fn a_list_and_its_names_are_found_again_however_many_others_came_since() {
        let names: Vec<String> = (0..20).map(|n| format!("name_{n:02}")).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();

        let mut value = Written::new();
        let lists: Vec<u32> = names.iter().map(|name| value.list(&[name])).collect();
        for (name, list) in names.iter().zip(lists) {
            assert_eq!(value.list(&[name]), list, "{name}");
        }

        let all = value.list(&names);
        assert!(value.borrows(all));
        for name in names {
            assert_eq!(value.times(name), 1, "{name}");
        }
    }

    #[test]
    fn a_list_borrows_the_names_that_stand_already_where_that_takes_fewer_bytes() {
        let mut value = Written::new();
        let two = value.list(&["field_a", "field_b"]);
        let three = value.list(&["field_a", "field_b", "field_c"]);
        let one = value.list(&["field_c"]);

        assert!(!value.borrows(two));
        assert!(value.borrows(three));
        assert!(value.borrows(one));
        for name in ["field_a", "field_b", "field_c"] {
            assert_eq!(value.times(name), 1, "{name}");
        }

        // What tells where two names stand, in a value of less than 256 bytes, then in a longer one,
        // takes as many bytes as the first name of each of these pairs, and fewer than the second.
        for (before, name, borrows) in [
            (0, "ab", false),
            (0, "abc", true),
            (256, "abcd", false),
            (256, "abcde", true),
        ] {
            let mut value = Written::new();
            value.buf.resize(HEADER_LEN + before, 0);
            value.list(&[name]);
            let two = value.list(&[name, "z"]);

            assert_eq!(value.borrows(two), borrows, "{name}");
        }

        // A single byte tells the length of a name that is borrowed.
        for (len, borrows) in [(255, true), (256, false)] {
            let mut value = Written::new();
            let long = "x".repeat(len);
            value.list(&[&long]);
            let two = value.list(&[&long, "y"]);

            assert_eq!(value.borrows(two), borrows, "{len}");
        }

        // The names of a large map are its own, and no list borrows them, whether the map comes first or not.
        let keys: Vec<String> = (0..=FEW).map(|n| format!("key_{n:04}")).collect();
        let keys: Vec<&str> = keys.iter().map(String::as_str).collect();
        let (few, many, last) = (&keys[..FEW], &keys[..], &keys[FEW..]);
        for lists in [[few, many, last], [many, few, last], [many, last, few]] {
            let mut value = Written::new();

            assert!(
                !lists
                    .map(|names| value.list(names))
                    .into_iter()
                    .any(|list| value.borrows(list))
            );
        }

        // Those of the largest list that is none are not, and it borrows others.
        let mut value = Written::new();
        value.list(few);
        let first = value.list(&few[..1]);
        assert!(value.borrows(first));

        let mut value = Written::new();
        value.list(&few[1..]);
        let all = value.list(few);
        assert!(value.borrows(all));
    }

    #[test]
    fn hardly_two_short_names_have_one_fingerprint() {
        // The numbers, which the keys of a map may be, then the names of one to three letters.
        let mut names: Vec<String> = (0..10_000).map(|n| n.to_string()).collect();
        for first in 'a'..='z' {
            names.push(first.into());
            for second in 'a'..='z' {
                names.push([first, second].iter().collect());
                names.extend(('a'..='z').map(|third| [first, second, third].iter().collect::<String>()));
            }
        }

        // As among that many numbers drawn at random.
        let prints: HashSet<u32> = names.iter().map(|name| fingerprint(name.as_bytes())).collect();
        let alike = names.len() - prints.len();
        assert!(alike < 3, "{alike}");
    }

    #[test]
    fn two_names_of_one_fingerprint_stand_apart_and_so_do_two_lists() {
        let of_list = |name: &str| fingerprint_of_all([name.as_bytes()].into_iter());

        let names = ["name_39260", "name_70882"];
        assert_eq!(fingerprint(names[0].as_bytes()), fingerprint(names[1].as_bytes()));
        let lists = ["name_11335", "name_47320"];
        assert_eq!(of_list(lists[0]), of_list(lists[1]));

        // Each of them comes first in turn: the bytes end with it, which leaves no room there for a longer one.
        for [one, other] in [names, lists] {
            for [first, second] in [[one, other], [other, one]] {
                let mut value = Written::new();

                assert_ne!(value.list(&[first]), value.list(&[second]));
            }
        }
    }

    #[test]
    fn a_name_never_passes_for_a_list_of_fields() {
        // A key of a map may be any text. Each of these holds the bytes of a list of one field,
        // behind the print of another name, and is mixed into the same number as that list:
        // an object that took it for its own list would lose its field.
        for (forged, name) in [("\0\x01\0\x01e..aaafgnfce", "e"), ("\0\x01\0\x01a..aabtqbs4o", "a")] {
            let prints = [mixed_name(0, forged.as_bytes()), mixed_name(1, name.as_bytes())].map(|mix| mix >> u32::BITS);
            assert_eq!(prints[0], prints[1]);

            let mut value = Written::new();
            value.list(&[forged]);
            value.list(&[name]);
        }
    }

    #[test]
    fn nearly_every_list_is_found_again_among_a_thousand_others() {
        // Long names begin and end alike as well.
        for (begin, end) in [("", ""), ("a_name_that_begins_as_", "_and_ends_as_all_the_others")] {
            let mut value = Written::new();
            let objects: Vec<[String; 2]> = (0..1_000)
                .map(|n| [("first", n % 40), ("second", n / 40)].map(|(name, n)| format!("{name}{begin}{n}{end}")))
                .collect();

            let mut lists = || {
                objects
                    .iter()
                    .map(|[first, second]| value.list(&[first, second]))
                    .collect::<Vec<_>>()
            };

            // The others lost their place to one that came later: a second list holds their names.
            let written = lists();
            let found = written
                .iter()
                .zip(lists())
                .filter(|(list, again)| *list == again)
                .count();
            assert!(found > 980, "{found}");
        }
    }

    #[test]
    fn the_names_that_a_type_declares_make_the_same_bytes_as_any_others() {
        /// More lists than those that an object is compared with first, some of which hold the names of others.
        const TYPES: [&[&str]; 8] = [
            &["city", "company", "country", "name"],
            &["product", "quantity", "unit_price"],
            &["customer", "id", "lines", "note", "status"],
            &["name", "quantity"],
            &[],
            &["id"],
            &["city", "company", "country", "name", "postal_code"],
            &[
                "a_name_that_takes_more_than_sixteen_bytes",
                "another_one_that_takes_as_many",
            ],
        ];

        // Each sequence goes through the types in an order of its own, some of them many times in a row,
        // past the bound on the names, since nothing stands between two objects.
        for seed in 1..50_usize {
            let sequence: Vec<usize> = (0..200).map(|n| (n * seed + n / seed) % TYPES.len()).collect();

            let (mut by_names, mut declared, mut mixed) = (Written::new(), Written::new(), Written::new());
            for (n, index) in sequence.into_iter().enumerate() {
                let names = TYPES[index];
                let list = by_names.list(names);

                assert_eq!(declared.declared(names), list, "object {n} of sequence {seed}");
                assert_eq!(
                    if n % 3 == 0 {
                        mixed.list(names)
                    } else {
                        mixed.declared(names)
                    },
                    list,
                    "object {n} of sequence {seed}"
                );
            }

            assert_eq!(declared.buf, by_names.buf, "{seed}");
            assert_eq!(mixed.buf, by_names.buf, "{seed}");
        }

        // The names of two types may stand at one address, where those of the one begin those of the other.
        static NAMES: [&str; 3] = ["age", "name", "tags"];
        let mut value = Written::new();
        for len in [2, 3, 1, 0] {
            value.declared(&NAMES[..len]);
        }
    }

    #[test]
    fn the_names_of_a_value_take_no_more_bytes_than_a_walk_reads() {
        // A name that a list may borrow, and one that is too long for it.
        for len in [200, 1_000] {
            let long = "x".repeat(len);
            let lists: [&[&str]; 2 * RECENT] = [
                &[&long],
                &["a", &long],
                &["b", &long],
                &["a", "b", &long],
                &["c", &long],
                &["a", "c", &long],
                &["b", "c", &long],
                &["a", "b", "c", &long],
            ];

            // A single list, a few, then more than those that an object is compared with first, which come in turn.
            for kinds in [1, 2, RECENT, 2 * RECENT] {
                let mut value = Written::new();
                let mut used = 0;

                for names in lists[..kinds].iter().cycle().take(1_000) {
                    value.list(names);
                    used += names.iter().map(|name| name.len() as u64).sum::<u64>();

                    assert!(used <= names_room(value.buf.len()), "{kinds} lists");
                }

                // They are shared nonetheless, up to that bound.
                let times = value.times(&long);
                assert!(
                    times <= 1_000 / (NAME_TIMES as usize - 1) + kinds,
                    "{times}, {kinds} lists"
                );
            }
        }
    }

    #[test]
    fn the_places_that_follow_the_last_one_are_the_first_ones() {
        let mut places = Places::default();
        let len = places.places.len() as u32;

        // Each of them is looked for from the last place on, past the largest number that 32 bits hold.
        let prints = [0, 1, 2].map(|n| u32::MAX - n * len);
        for (print, at) in prints.into_iter().zip(1..) {
            places.insert(print, at);
        }

        assert_eq!(prints.map(|print| places.get(print)), [1, 2, 3].map(Some));
    }

    #[test]
    fn a_part_that_finds_no_place_takes_that_of_another_one() {
        let mut places = Places::default();
        let len = places.places.len() as u32;

        // Each of them is looked for from the same place on.
        let prints: Vec<u32> = (1..=Places::CLOSE as u32 + 1).map(|n| n * len * 8 + 3).collect();
        for print in &prints[..Places::CLOSE] {
            assert_eq!(places.get(*print), None);

            places.insert(*print, print + 1);
        }
        for print in &prints[..Places::CLOSE] {
            assert_eq!(places.get(*print), Some(print + 1));
        }

        let last = prints[Places::CLOSE];
        assert_eq!(places.get(last), None);
        places.insert(last, 7);
        assert_eq!(places.get(last), Some(7));
        assert_eq!(places.get(prints[0]), None);
        assert_eq!(places.get(prints[1]), Some(prints[1] + 1));

        // One that is there already stands where it was noted last, and takes no other place.
        places.insert(prints[1], 9);
        assert_eq!(places.get(prints[1]), Some(9));
        assert_eq!(places.taken, Places::CLOSE);

        // Most of them have a place of their own again in a larger table.
        for print in 0..200 {
            places.insert(print * 0x0101_0101, print + 1);
        }
        assert!(places.places.len() as u32 > len);
        assert!((0..200).all(|print| places.get(print * 0x0101_0101) == Some(print + 1)));
    }
}
