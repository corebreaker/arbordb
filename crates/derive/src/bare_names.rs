//! A test of the names that the code of the derive holds, for every shape of a definition and every attribute:
//! none that the definition, or what stands around it, may give another meaning.
//!
//! A definition may take any name for its type, its parameters, its fields and the functions that its attributes give,
//! and so may its module for an item, a macro or a trait, none of which the derive sees:
//! a name that its code wrote bare would mean theirs there, and fail to compile, or do something else.
//! So the code of the derive names:
//!
//! - what it declares, a parameter, a local, a label, a lifetime or a type parameter, by a name that starts with `__`;
//! - what a crate holds by its whole path, from `::core`, `::std` or `::arbordb`, a macro and a primitive type included
//!   (`::core::primitive::bool`), and those that the prelude would bring;
//! - a function of a trait, or of a type, by the path of either, and never as a method, which a trait of the module may
//!   have too.

use proc_macro2::{Delimiter, Spacing, TokenStream, TokenTree};
use syn::{parse2, parse_str, File};

use crate::expand::expand;

/// The definitions of structs, and of types stored as another one, which hold every attribute that these take.
/// Each name that a definition holds is told from one that the derive writes by the `user` in it.
const DEFINITIONS: [&str; 14] = [
    r#"
        #[deprecated]
        #[arbor(rename_all = "camelCase")]
        #[arbor(index(name = "by_id", columns(user_id, user_rank desc), unique(nulls-not-distinct)))]
        #[arbor(index(name = "by_rank", columns(user_rank)))]
        #[arbor(index(name = "by_note", columns(user_note.user_text, user_hint.user_note.user_text desc)))]
        pub struct UserRow {
            pub user_id: UserId,
            #[allow(dead_code)]
            #[arbor(rename = "rank", alias = "grade", alias = "level")]
            user_rank: UserRank,
            #[arbor(default)]
            user_note: UserNote,
            #[arbor(alias = "tip", default = "user_hint")]
            user_hint: UserHint,
            #[arbor(skip)]
            user_cache: UserCache,
            #[arbor(skip_store, default = "UserList<UserId>::user_new")]
            user_left: UserList<UserId>,
            #[arbor(skip_load)]
            user_seen: UserSeen,
            #[arbor(skip_store_if = "user_is_empty")]
            user_text: UserText,
        }
    "#,
    r#"
        pub(crate) struct UserCustom {
            #[arbor(store_with = "user_store")]
            user_in: UserIn,
            #[arbor(load_with = "user_load", skip_store_if = "user_is_empty")]
            user_out: UserOut,
            #[arbor(with = "user_codec")]
            user_both: UserBoth,
        }
    "#,
    r#"
        struct UserFlattening {
            user_id: UserId,
            #[arbor(alias = "older")]
            user_rank: UserRank,
            #[arbor(flatten)]
            user_audit: UserAudit,
            #[arbor(flatten)]
            user_place: UserPlace,
        }
    "#,
    r#"
        #[arbor(index(name = "by_id", columns(user_id, user_flat.user_rank)))]
        struct UserGeneric<'user, UserT: UserTrait<'user>, const USER_N: UserSize>
        where
            Self: UserListed,
        {
            user_id: UserId,
            user_values: UserList<&'user UserT, USER_N>,
            user_others: UserList<Self>,
            #[arbor(flatten)]
            user_flat: UserT,
            #[arbor(flatten)]
            user_audit: UserAudit<UserT>,
        }
    "#,
    r#"
        #[arbor(bound = "UserT: UserTrait")]
        struct UserBounded<UserT> {
            #[arbor(skip)]
            user_marker: UserMarker<UserT>,
        }
    "#,
    r#"
        #[repr(C, packed)]
        struct UserPacked {
            user_kind: UserKind,
            #[arbor(skip_store_if = "user_is_zero", default)]
            user_size: UserSize,
        }
    "#,
    r#"
        #[repr(C, packed)]
        struct UserPackedCustom {
            user_kind: UserKind,
            #[arbor(with = "user_codec")]
            user_both: UserBoth,
            #[arbor(flatten)]
            user_audit: UserAudit,
        }
    "#,
    "struct UserNothing {}",
    r#"
        #[arbor(positional)]
        #[arbor(index(name = "by_id", columns(user_id, user_note.user_text desc)))]
        struct UserPositional<UserT> {
            user_id: UserT,
            #[arbor(skip)]
            user_cache: UserCache,
            #[arbor(default)]
            user_note: UserNote,
            #[arbor(skip_load)]
            user_seen: UserSeen,
            #[arbor(with = "user_codec")]
            user_both: UserBoth,
            #[arbor(default = "user_size", skip_store_if = "user_is_zero")]
            user_size: UserSize,
        }
    "#,
    r#"
        #[repr(C, packed)]
        #[arbor(positional)]
        struct UserPackedList {
            user_kind: UserKind,
            #[arbor(skip_store_if = "user_is_zero")]
            user_size: UserSize,
        }
    "#,
    r#"
        #[repr(C, packed)]
        #[arbor(positional)]
        struct UserPackedCustomList {
            user_kind: UserKind,
            #[arbor(with = "user_codec")]
            user_both: UserBoth,
        }
    "#,
    "#[arbor(positional)] struct UserNoElement {}",
    r#"
        #[arbor(from = "UserRepr<UserT>", into = "UserRepr<UserT>")]
        struct UserDelegated<UserT>(UserT);
    "#,
    r#"
        #[arbor(try_from = "UserRepr", into = "UserRepr")]
        enum UserChecked { UserOne, UserTwo }
    "#,
];

/// The attributes that give each tagging to an enum: external, internal, adjacent, then untagged.
const TAGGINGS: [&str; 4] = [
    "",
    r#"#[arbor(tag = "kind")]"#,
    r#"#[arbor(tag = "kind", content = "of")]"#,
    "#[arbor(untagged)]",
];

/// The variants whose attributes every tagging takes, which hold every one that an element or a field of theirs takes.
/// `UserStruct` tells its fields one by one to be stored, since it holds what a `Writer` alone takes (`encoding`),
/// and `UserWrittenStruct` does not.
const VARIANTS: &str = r#"
    UserUnit,
    UserNewtype(UserId),
    UserNewtypeDefault(#[arbor(skip_load, default = "user_make")] UserId),
    UserNewtypeLeftOut(#[arbor(skip)] UserId),
    UserNewtypeCustom(#[arbor(with = "user_codec")] UserId),
    UserTuple(
        UserId,
        #[arbor(skip)] UserId,
        #[arbor(skip_load)] UserId,
        #[arbor(default, skip_store_if = "user_is_zero")] UserId,
    ),
    UserEmptyTuple(),
    UserStruct {
        user_id: UserId,
        #[arbor(alias = "older", default)]
        user_rank: UserRank,
        #[arbor(skip)]
        user_cache: UserCache,
        #[arbor(skip_store_if = "user_is_empty", store_with = "user_store", load_with = "user_load")]
        user_text: UserText,
        #[arbor(flatten)]
        user_audit: UserAudit,
        #[arbor(flatten)]
        user_place: UserPlace,
    },
    UserWrittenStruct {
        user_id: UserId,
        #[arbor(skip_store)]
        user_cache: UserCache,
        #[arbor(skip_store_if = "user_is_empty")]
        user_text: UserText,
    },
    UserEmptyStruct {},
"#;

/// The variants whose attributes give them a tag, which an untagged enum has not.
const TAGGED_VARIANTS: &str = r#"
    #[arbor(rename = "renamed", alias = "older", alias = "oldest")]
    UserRenamed(UserId),
    #[arbor(other)]
    UserOther,
"#;

/// Every definition: [`DEFINITIONS`], then an enum with no variant, one with them all and a generic one, per tagging.
fn definitions() -> Vec<String> {
    let mut definitions: Vec<String> = DEFINITIONS.map(String::from).into();

    for tagging in TAGGINGS {
        let tagged = if tagging.contains("untagged") {
            ""
        } else {
            TAGGED_VARIANTS
        };

        definitions.extend([
            format!("{tagging} pub enum UserNever {{}}"),
            format!("{tagging} enum UserEvent {{ {VARIANTS} {tagged} }}"),
            format!(
                "{tagging} #[arbor(expecting = \"an event\")] \
                 enum UserGeneric<'user, UserT, const USER_N: UserSize> {{ {VARIANTS} }}"
            ),
        ]);
    }

    definitions
}

/// The words of the language that the code of the derive holds, which nothing may have for a name.
const KEYWORDS: [&str; 27] = [
    "_", "'static", "as", "break", "const", "crate", "dyn", "else", "enum", "false", "fn", "for", "if", "impl", "in",
    "let", "match", "mut", "pub", "return", "self", "Self", "static", "struct", "true", "type", "where",
];

/// Reads `code` as `words`: its names, its signs, each as a whole one (`::`, `->`), its literals,
/// and the brackets of its groups. An attribute is left out: the compiler reads it.
fn read(code: TokenStream, words: &mut Vec<String>) {
    let mut joint = false;

    for token in code {
        let (word, joined) = match token {
            TokenTree::Group(_) if words.last().is_some_and(|word| word == "#") => {
                words.pop();

                continue;
            }
            TokenTree::Group(group) => {
                let (open, close) = match group.delimiter() {
                    Delimiter::Brace => ("{", "}"),
                    Delimiter::Bracket => ("[", "]"),
                    Delimiter::Parenthesis | Delimiter::None => ("(", ")"),
                };

                words.push(String::from(open));
                read(group.stream(), words);
                words.push(String::from(close));
                joint = false;

                continue;
            }
            TokenTree::Punct(sign) => (sign.to_string(), sign.spacing() == Spacing::Joint),
            token => (token.to_string(), false),
        };

        match words.last_mut() {
            Some(last) if joint && word != "'" => last.push_str(&word),
            _ => words.push(word),
        }

        joint = joined;
    }
}

/// Whether `word` is a name, or a word of the language: that of a lifetime, or of a label, included.
fn is_name(word: &str) -> bool {
    let name = word.trim_prefix('\'');

    name.starts_with(|first: char| first == '_' || first.is_alphabetic())
        && name.chars().all(|char| char == '_' || char.is_alphanumeric())
}

/// The words around one, each empty where there is none.
struct Around<'w> {
    /// The one before the word just before it.
    earlier: &'w str,
    /// The one just before it.
    before:  &'w str,
    /// The one just after it.
    after:   &'w str,
    /// The bracket that opens the group that holds it.
    group:   &'w str,
}

impl Around<'_> {
    /// Whether the word goes on with a path, after a `::`, in what the path already names,
    /// rather than starting one, after a `::` that nothing stands before.
    fn goes_on(&self) -> bool {
        let named = self.earlier == "Self" || is_name(self.earlier) && !KEYWORDS.contains(&self.earlier);
        let closed = self.earlier.ends_with('>') && !matches!(self.earlier, "->" | "=>");

        self.before != "::" || named || closed
    }

    /// Whether `name`, that of the word, means what the derive means wherever its code stands.
    fn tells(&self, name: &str) -> bool {
        if self.before.ends_with("::") {
            return self.goes_on() || ["core", "std", "arbordb"].contains(&name);
        }

        // A field, unless it is a method.
        if self.before == "." {
            return self.after != "(" && !self.after.starts_with("::");
        }

        let own = name.trim_start_matches('\'').starts_with("__");

        if own || name.to_lowercase().contains("user") || KEYWORDS.contains(&name) {
            return true;
        }

        match self.before {
            // An item of an impl, which belongs to its trait, or to its type.
            "fn" | "const" | "type" => !self.group.is_empty(),
            // A field of a struct, where the derive declares it, or gives it its value.
            "{" | "," | "pub" | ")" => self.group == "{" && self.after == ":" && !name.starts_with('\''),
            _ => false,
        }
    }
}

/// The names that `code`, the items that the derive writes, holds bare: what stands around them may have the same.
/// A string is one where it formats a value by a name of that kind (`"unknown tag: {tag}"`).
fn bare_names(code: TokenStream) -> Vec<String> {
    let mut words = Vec::new();
    read(code, &mut words);

    let word_at = |index: Option<usize>| index.and_then(|index| words.get(index)).map_or("", String::as_str);
    let mut groups = Vec::new();
    let mut bare = Vec::new();

    for (index, word) in words.iter().enumerate() {
        let told = match word.as_str() {
            "{" | "(" | "[" => {
                groups.push(word.as_str());

                true
            }
            "}" | ")" | "]" => {
                groups.pop();

                true
            }
            string if string.starts_with('"') => string
                .split('{')
                .skip(1)
                .all(|value| value.starts_with("__") || !value.starts_with(char::is_alphabetic)),
            name if is_name(name) => {
                let around = Around {
                    earlier: word_at(index.checked_sub(2)),
                    before:  word_at(index.checked_sub(1)),
                    after:   word_at(Some(index + 1)),
                    group:   groups.last().copied().unwrap_or_default(),
                };

                around.tells(name)
            }
            _ => true,
        };

        if !told {
            bare.push(word.clone());
        }
    }

    bare
}

#[test]
fn the_derive_writes_no_bare_name_whatever_the_definition() {
    for definition in definitions() {
        let code = expand(parse_str(&definition).unwrap()).unwrap();

        // The derive takes each definition, and writes items for it.
        assert!(!parse2::<File>(code.clone()).unwrap().items.is_empty());
        assert_eq!(bare_names(code), Vec::<String>::new(), "in the code of {definition}");
    }
}

#[test]
fn a_bare_name_is_found_wherever_it_stands() {
    for (code, bare) in [
        ("fn user(at: ::core::primitive::u8) {}", "at"),
        ("fn user<W>() {}", "W"),
        ("fn user<'t>() {}", "'t"),
        ("fn user() { let reader = 0; }", "reader"),
        ("fn user() { let reader: ::std::string::String; }", "reader"),
        ("fn user() { for index in 0..1 {} }", "index"),
        ("fn user() { 'attempt: {} }", "'attempt"),
        ("fn user() { __value.clone(); }", "clone"),
        ("fn user() { __value.into::<UserRow>(); }", "into"),
        ("fn user() -> bool { true }", "bool"),
        ("fn user() { Vec::<UserRow>::new(); }", "Vec"),
        ("fn user() { match __a { __b => drop(__b) } }", "drop"),
        ("fn user() { matches!(__a, __b) }", "matches"),
        ("fn user() -> ::serde::Error {}", "serde"),
        (
            "fn user() { ::std::format!(\"no variant at '{at}'\") }",
            "\"no variant at '{at}'\"",
        ),
        ("const CHECK: () = ();", "CHECK"),
        ("struct Accessor;", "Accessor"),
    ] {
        assert_eq!(bare_names(parse_str(code).unwrap()), [bare], "in {code}");
    }
}
