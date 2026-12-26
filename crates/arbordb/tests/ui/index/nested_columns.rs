//! Index columns on a field of a field (`place.city`) that the struct which declares the index refuses by itself,
//! whatever the types of its fields: one whose first field is none of its own, or one that it never stores,
//! and one that names the same fields as an earlier column of its index, whatever their directions.
//! Each is refused where it is written, all those of a struct at once.
//! So is a column written as anything but identifiers with a dot between them.
//! What the types of the fields refuse is told in `nested_fields.rs`.

use arbordb::AData;

/// Where something stands.
#[derive(AData, Default)]
struct Place {
    city: String,
    zip:  i64,
}

/// Columns that go through a field that the struct lacks, alone and after a sound column,
/// then through one that it never stores.
#[derive(AData)]
#[arbor(index(name = "by_city", columns(plce.city)))]
#[arbor(index(name = "by_name_city", columns(name, palce.city desc)))]
#[arbor(index(name = "by_cached", columns(cached.city)))]
#[arbor(index(name = "by_former", columns(former.city)))]
struct Shop {
    name:   String,
    place:  Place,
    #[arbor(skip)]
    cached: Place,
    #[arbor(skip_store)]
    former: Place,
}

/// A field of a field named twice, in two directions, then by raw identifiers;
/// two fields of one struct are two columns, and so are two fields of one name in two structs.
#[derive(AData)]
#[arbor(index(name = "by_city", columns(place.city, name, place.city desc)))]
#[arbor(index(name = "by_zip", columns(place.zip, r#place.r#zip)))]
#[arbor(index(name = "by_places", columns(place.city, place.zip, other.city, other.zip)))]
struct Stand {
    name:  String,
    place: Place,
    other: Place,
}

/// A column that ends with a dot.
#[derive(AData)]
#[arbor(index(name = "by_nothing", columns(place.)))]
struct Open {
    place: Place,
}

/// A column that names an element by its position.
#[derive(AData)]
#[arbor(index(name = "by_position", columns(place.0)))]
struct Numbered {
    place: Place,
}

/// A column written as the path of its field in a value.
#[derive(AData)]
#[arbor(index(name = "by_path", columns(place/city)))]
struct Slashed {
    place: Place,
}

/// A column written as a text.
#[derive(AData)]
#[arbor(index(name = "by_text", columns("place.city")))]
struct Quoted {
    place: Place,
}

fn main() {}
