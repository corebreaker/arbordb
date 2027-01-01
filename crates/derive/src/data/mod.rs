//! Codegen for the struct's `AData` impl (store / load), whatever the container that holds its fields:
//! an object, each field at its name, or the list of a positional struct, each at its position.

mod a_data_impl;
mod borrowed;
mod layout;
mod list;
mod object;

pub(crate) use self::{a_data_impl::a_data_impl, object::tell_parts};
