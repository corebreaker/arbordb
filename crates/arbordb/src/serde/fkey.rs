//! Serde for a link ([`FKey`]): the text that it prints, in any format.
//!
//! So a type that Serde stores holds each of its links as a text, which reads back as the link:
//! an index column finds a [`Str`](crate::data::Scalar::Str) there, and no [`FKey`](crate::data::Scalar::FKey).

use std::{fmt, marker::PhantomData};

use serde::{
    de::{self, Visitor},
    Deserialize,
    Deserializer,
    Serialize,
    Serializer,
};

use crate::FKey;

impl<T> Serialize for FKey<T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de, T> Deserialize<'de> for FKey<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_str(LinkVisitor(PhantomData))
    }
}

/// Reads a link to a `T` from its text.
struct LinkVisitor<T>(PhantomData<fn() -> T>);

impl<T> Visitor<'_> for LinkVisitor<T> {
    type Value = FKey<T>;

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("the text of a link, `fkey:<table>:<UUID>`")
    }

    fn visit_str<E: de::Error>(self, text: &str) -> Result<FKey<T>, E> {
        text.parse().map_err(E::custom)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;
    use crate::{data::Scalar, Value};

    /// The text of a link.
    const LINK: &str = "fkey:users:00000000-0000-0000-0000-000000000007";

    #[test]
    fn a_link_goes_through_serde_as_its_text_even_as_the_key_of_a_map() {
        let link: FKey<u8> = LINK.parse().unwrap();

        let json = serde_json::to_string(&link).unwrap();
        assert_eq!(json, format!("\"{LINK}\""));
        assert!(serde_json::from_str::<FKey<u8>>(&json).unwrap() == link);

        // So ArborDb stores it, in a value that Serde writes.
        let value = Value::from_serde_value(&link).unwrap();
        assert_eq!(value, Value::Leaf(Scalar::Str(String::from(LINK))));
        assert!(value.to_serde_value::<FKey<u8>>().unwrap() == link);

        let ages = HashMap::from([(link, 7_u8)]);
        let value = Value::from_serde_value(&ages).unwrap();
        assert!(value.to_serde_value::<HashMap<FKey<u8>, u8>>().unwrap() == ages);
    }

    #[test]
    fn a_text_that_is_no_link_is_refused() {
        for (json, told) in [
            ("\"users\"", "'users' is no link"),
            ("7", "expected the text of a link, `fkey:<table>:<UUID>`"),
        ] {
            let refused = serde_json::from_str::<FKey>(json).unwrap_err().to_string();

            assert!(refused.contains(told), "{refused}");
        }
    }
}
