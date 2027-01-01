//! The parts of a container one of which only a [`Writer`](crate::access::Writer) takes:
//! a field that a function of the user's own stores (`store_with`, `with`), or a flattened type written by hand.
//!
//! The derive writes the bytes of any other container straight away (`arbordb-derive`, `encoding`).
//! It has no code that writes those of such a field, and the function may go anywhere in the container:
//! it may look at a field stored before its own, write another one, or remove it.
//!
//! So the container tells its parts one by one ([`Tell`]), in the order of its `store`:
//! those that their types write, by reference, and those that a function writes, through [`Parts`],
//! which keeps in memory what the function wrote, and that alone.
//! Once they have all come, the bytes of each are written, in the order that the container holds them.
//! A function that asks for more than its own field has the parts before it built in memory too,
//! and finds there what the `store` of the container would have written by then.

mod container;
mod fields;
mod part;
mod state;
mod tell;

pub use self::{
    container::{encode_parts, Parts},
    fields::store_parts,
    tell::Tell,
};
