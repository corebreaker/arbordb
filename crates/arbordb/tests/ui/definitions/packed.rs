//! A packed struct whose field cannot be copied out of it, where no reference to the field may stand:
//! the error points at the field.

use arbordb::AData;

#[derive(AData)]
#[repr(packed)]
struct Header {
    kind: u8,
    name: String,
}

fn main() {}
