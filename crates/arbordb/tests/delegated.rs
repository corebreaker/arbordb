//! A type stored as another one (`from` / `into` / `try_from`): the other type is stored and loaded in its place,
//! whatever the shape of the type, a struct of any kind, an enum or a union.
//!
//! So it takes no attribute that describes how it would be stored itself:
//! the container's `rename_all`, `tag`, `content`, `untagged`, `expecting` and `index`,
//! and any `#[arbor(...)]` on one of its variants or fields, a known attribute and an unknown one alike,
//! fail to compile, each where it is written (the cases under `tests/ui/delegated`).
//! Its `bound` still bounds the impl of a generic type,
//! and the attributes of other namespaces, doc comments included, are left alone.

#![cfg(feature = "derive")]

use arbordb::{data::encodes_as_stored, AData, ArborDb};

/// A temperature stored as its hundredths of a degree, whose field carries a doc comment alone.
#[derive(AData, Debug, Clone, PartialEq)]
#[arbor(from = "i64", into = "i64")]
struct Temperature {
    /// The hundredths of a degree Celsius.
    hundredths: i64,
}

impl From<i64> for Temperature {
    fn from(hundredths: i64) -> Self {
        Self {
            hundredths,
        }
    }
}

impl From<Temperature> for i64 {
    fn from(temperature: Temperature) -> Self {
        temperature.hundredths
    }
}

/// A shape stored as its description, whose variants and fields carry doc comments alone.
#[derive(AData, Debug, Clone, PartialEq)]
#[arbor(try_from = "String", into = "String")]
enum Shape {
    /// A point.
    Point,
    /// A square.
    Square(
        /// The side.
        u32,
    ),
    /// A rectangle.
    Rectangle {
        /// The width.
        width:  u32,
        /// The height.
        height: u32,
    },
}

impl From<Shape> for String {
    fn from(shape: Shape) -> Self {
        match shape {
            Shape::Point => String::from("point"),
            Shape::Square(side) => format!("square {side}"),
            Shape::Rectangle {
                width,
                height,
            } => format!("rectangle {width} {height}"),
        }
    }
}

impl TryFrom<String> for Shape {
    type Error = String;

    fn try_from(description: String) -> Result<Self, String> {
        let words: Vec<&str> = description.split(' ').collect();
        let number = |word: &str| word.parse::<u32>().map_err(|error| error.to_string());

        match words[..] {
            ["point"] => Ok(Self::Point),
            ["square", side] => Ok(Self::Square(number(side)?)),
            ["rectangle", width, height] => Ok(Self::Rectangle {
                width:  number(width)?,
                height: number(height)?,
            }),
            _ => Err(format!("no shape is described as \"{description}\"")),
        }
    }
}

/// The four bytes of a number, stored as an integer, whose fields carry doc comments alone.
#[derive(AData, Clone, Copy)]
#[arbor(from = "u32", into = "u32")]
union Bits {
    /// The bytes, read as an integer.
    int:   u32,
    /// The bytes, read as a float.
    float: f32,
}

impl From<u32> for Bits {
    fn from(int: u32) -> Self {
        Self {
            int,
        }
    }
}

impl From<Bits> for u32 {
    fn from(bits: Bits) -> Self {
        // SAFETY: both fields are four bytes wide, and any four bytes form a `u32`.
        unsafe { bits.int }
    }
}

/// A stack stored as the list of its items, whose `bound` adds the `Clone` that its conversion needs
/// to the default `T: AData`.
#[derive(AData, Debug, Clone, PartialEq)]
#[arbor(from = "Vec<T>", into = "Vec<T>", bound = "T: AData + Clone")]
struct Stack<T> {
    /// The items, the top one last.
    items: Vec<T>,
}

impl<T> From<Vec<T>> for Stack<T> {
    fn from(items: Vec<T>) -> Self {
        Self {
            items,
        }
    }
}

impl<T> From<Stack<T>> for Vec<T> {
    fn from(stack: Stack<T>) -> Self {
        stack.items
    }
}

#[test]
fn a_type_stored_as_another_one_is_stored_and_loaded_as_that_type_whatever_its_shape() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    let w = table.write().unwrap();

    let temperature = Temperature {
        hundredths: 2150,
    };

    assert!(encodes_as_stored(&temperature).unwrap());
    w.store("temperature", &temperature).unwrap();
    assert_eq!(w.load::<i64>("temperature").unwrap(), Some(2150));
    assert_eq!(w.load::<Temperature>("temperature").unwrap(), Some(temperature));

    let shapes = [
        ("point", Shape::Point, "point"),
        ("square", Shape::Square(3), "square 3"),
        (
            "rectangle",
            Shape::Rectangle {
                width:  4,
                height: 5,
            },
            "rectangle 4 5",
        ),
    ];

    for (name, shape, description) in shapes {
        assert!(encodes_as_stored(&shape).unwrap());
        w.store(name, &shape).unwrap();
        assert_eq!(w.load::<String>(name).unwrap().as_deref(), Some(description));
        assert_eq!(w.load::<Shape>(name).unwrap(), Some(shape));
    }

    let bits = Bits {
        float: 1.5,
    };

    assert!(encodes_as_stored(&bits).unwrap());
    w.store("bits", &bits).unwrap();
    assert_eq!(w.load::<u32>("bits").unwrap(), Some(1.5f32.to_bits()));
    assert_eq!(w.load::<Bits>("bits").unwrap().map(u32::from), Some(1.5f32.to_bits()));
}

#[test]
fn a_generic_type_stored_as_another_one_is_bounded_by_its_bound() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    let w = table.write().unwrap();

    let stack = Stack {
        items: vec![1i64, 2, 3],
    };

    assert!(encodes_as_stored(&stack).unwrap());
    w.store("stack", &stack).unwrap();
    assert_eq!(w.load::<Vec<i64>>("stack").unwrap(), Some(vec![1, 2, 3]));
    assert_eq!(w.load::<Stack<i64>>("stack").unwrap(), Some(stack));
}

#[test]
fn an_attribute_that_a_type_stored_as_another_one_has_no_use_for_fails_to_compile() {
    trybuild::TestCases::new().compile_fail("tests/ui/delegated/*.rs");
}
