//! Index columns on a field of a field (`order.id`) that the types of the fields refuse.
//! A column goes through a derived struct, an option of one, a type stored as one, or a pointer to one,
//! since the derive knows the fields of no other type: not through a scalar, a list, a map, an enum,
//! a `Result` or a `Bound` included, a `Value`, a type whose `AData` impl is written by hand,
//! nor a field that a function of its own stores,
//! nor through a second type stored as another one, or a second pointer.
//! It names a field that the struct there stores, by its identifier, rather than by the name at which it is stored,
//! and, like any other column, one whose type may be stored as a scalar other than `Null`.
//! Each column is refused at the field that stops it, all of them at once.

use std::{collections::BTreeMap, ops::Bound, rc::Rc};

use arbordb::{
    access::{Reader, Writer},
    data::{AFlatten, Leaf, LeafMut},
    path::VPath,
    AData,
    AdbResult,
};

/// A struct, stored as an object.
#[derive(AData)]
struct Place {
    city: String,
}

/// Stores a place as its city: the module of `with`.
mod city {
    use arbordb::{
        access::{Reader, Writer},
        path::VPath,
        AData,
        AdbResult,
    };

    use super::Place;

    /// Stores the city of `place`.
    pub fn store<W: Writer>(place: &Place, writer: &W, at: &VPath) -> AdbResult<()> {
        place.city.store(writer, at)
    }

    /// Loads a place from its city.
    pub fn load<R: Reader>(reader: &R, at: &VPath) -> AdbResult<Place> {
        let city = String::load(reader, at)?;

        Ok(Place {
            city,
        })
    }
}

/// What is kept of a change, which an order flattens.
#[derive(AData)]
struct Audit {
    author: String,
}

/// When a change was made, which an order flattens too: its impl, written by hand, stores an object.
struct Stamp {
    at: i64,
}

impl AData for Stamp {
    type Mut<'t> = LeafMut<'t, i64>;
    type Ref<'t> = Leaf<'t, i64>;

    fn store<W: Writer>(&self, writer: &W, at: &VPath) -> AdbResult<()> {
        writer.ensure_container(at, false)?;
        self.at.store(writer, &at.child_name("at"))
    }

    fn load<R: Reader>(reader: &R, at: &VPath) -> AdbResult<Self> {
        let at = i64::load(reader, &at.child_name("at"))?;

        Ok(Self {
            at,
        })
    }
}

impl AFlatten for Stamp {}

/// What a trade holds, whose fields the columns below name.
#[derive(AData)]
struct Order {
    #[arbor(rename = "number")]
    id:    i64,
    place: Place,
    tags:  Vec<String>,
    #[arbor(skip)]
    cache: i64,
    #[arbor(flatten)]
    audit: Audit,
    #[arbor(flatten)]
    stamp: Stamp,
    #[arbor(with = "city")]
    shop:  Place,
}

/// An enum, each variant of which holds fields of its own.
#[derive(AData)]
enum Side {
    Buy { limit: i64 },
    Sell,
}

/// An untagged enum that holds bare a struct, or nothing.
#[derive(AData)]
#[arbor(untagged)]
enum Spot {
    At(Place),
    Nowhere,
}

/// A type whose impl is written by hand, stored as a number.
struct Units {
    count: i64,
}

impl AData for Units {
    type Mut<'t> = LeafMut<'t, i64>;
    type Ref<'t> = Leaf<'t, i64>;

    fn store<W: Writer>(&self, writer: &W, at: &VPath) -> AdbResult<()> {
        self.count.store(writer, at)
    }

    fn load<R: Reader>(reader: &R, at: &VPath) -> AdbResult<Self> {
        let count = i64::load(reader, at)?;

        Ok(Self {
            count,
        })
    }
}

/// Columns that go through no struct: the derive knows no field of what the first field holds,
/// or, for the last one, of what a function stores in place of the struct.
#[derive(AData)]
#[arbor(index(name = "by_scalar", columns(symbol.len)))]
#[arbor(index(name = "by_list", columns(legs.id)))]
#[arbor(index(name = "by_map", columns(named.id)))]
#[arbor(index(name = "by_enum", columns(side.limit)))]
#[arbor(index(name = "by_untagged", columns(spot.city)))]
#[arbor(index(name = "by_hand", columns(units.count)))]
#[arbor(index(name = "by_flattened_by_hand", columns(stamp.at)))]
#[arbor(index(name = "by_function", columns(order.shop.city)))]
#[arbor(index(name = "by_result", columns(result.Ok, result.id)))]
#[arbor(index(name = "by_bound", columns(bound.Included)))]
struct Holder {
    symbol: String,
    legs:   Vec<Order>,
    named:  BTreeMap<String, Order>,
    side:   Side,
    spot:   Spot,
    units:  Units,
    #[arbor(flatten)]
    stamp:  Stamp,
    order:  Order,
    result: Result<Order, String>,
    bound:  Bound<i64>,
}

/// Columns that name no field that the struct stores: a slip, at two depths, the name at which a field is stored,
/// one that `skip` leaves out, and one of a flattened struct, which is a field of that struct alone.
#[derive(AData)]
#[arbor(index(name = "by_slip", columns(symbol, order.idd desc)))]
#[arbor(index(name = "by_slip_below", columns(order.place.town)))]
#[arbor(index(name = "by_stored_name", columns(order.number)))]
#[arbor(index(name = "by_skipped", columns(order.cache)))]
#[arbor(index(name = "by_flattened", columns(order.author)))]
struct Trade {
    order:  Order,
    symbol: String,
}

/// Columns on a field never stored as a scalar, in a struct and in an option of one:
/// a struct, a list, and two flattened fields, one of a derived struct, and one of a type written by hand.
#[derive(AData)]
#[arbor(index(name = "by_place", columns(order.place)))]
#[arbor(index(name = "by_tags", columns(maybe.tags, symbol)))]
#[arbor(index(name = "by_audit", columns(maybe.audit)))]
#[arbor(index(name = "by_stamp", columns(order.stamp)))]
struct Bundle {
    order:  Order,
    maybe:  Option<Order>,
    symbol: String,
}

/// A step of a route, which goes on to another one.
#[derive(AData, Clone)]
#[arbor(index(name = "by_next", columns(next.name)))]
#[arbor(index(name = "by_next_next", columns(next.next.name)))]
struct Step {
    name: String,
    next: Option<Next>,
}

/// The next step, stored as a step, which holds this type in turn:
/// a column goes through one type stored as another one, but through no second one that the other holds.
#[derive(AData, Clone)]
#[arbor(from = "Step", into = "Step")]
struct Next(Box<Step>);

impl From<Step> for Next {
    fn from(step: Step) -> Self {
        Self(Box::new(step))
    }
}

impl From<Next> for Step {
    fn from(next: Next) -> Self {
        *next.0
    }
}

/// A stage of a race, which holds the next one in a box: a column goes through one pointer,
/// but through no second one, whether what the first one holds leads to it, or is one itself.
#[derive(AData)]
#[arbor(index(name = "by_next", columns(next.name)))]
#[arbor(index(name = "by_next_next", columns(next.next.name)))]
#[arbor(index(name = "by_twice", columns(twice.city)))]
struct Stage {
    name:  String,
    next:  Option<Box<Stage>>,
    twice: Box<Rc<Place>>,
}

/// Columns that compile: a field of a field, of an option, of a flattened struct at two depths,
/// one that a function of its own stores, which may be a scalar, and one of what a pointer holds.
#[derive(AData)]
#[arbor(index(name = "by_id", columns(order.id, maybe.id)))]
#[arbor(index(name = "by_author", columns(order.audit.author, audit.author)))]
#[arbor(index(name = "by_shop", columns(order.shop, order.place.city)))]
#[arbor(index(name = "by_shared", columns(shared.place.city)))]
struct Accepted {
    order:  Order,
    maybe:  Option<Order>,
    #[arbor(flatten)]
    audit:  Audit,
    shared: Rc<Order>,
}

/// A column on a value of any shape, which may be a scalar, compiles, but none goes through it:
/// no type tells what stands there.
#[derive(AData)]
#[arbor(index(name = "by_payload", columns(payload)))]
#[arbor(index(name = "by_user", columns(payload.user)))]
struct Event {
    payload: arbordb::Value,
}

fn main() {}
