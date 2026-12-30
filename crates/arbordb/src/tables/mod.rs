//! The tables of a database: the name that each one has for the application,
//! and the identifier that it has in the file.
//!
//! In the file, a table keeps for life the name that it was created under, its **identifier**:
//! the engine holds the table by it, and the inode of each of its a-nodes, the record of each of its indexes
//! and each of its integrity tags name it. A rename so writes none of them, however large the table:
//! it records the new name alone, in `$metadata` ([`TableNames`]).
//!
//! No identifier is ever given twice. Once a table was renamed or deleted, each new one takes a number for its own:
//! it may have a name that another table left, and nothing that still tells of that other table leads to it.
//! Until then, the database records no name, and each table has its own for identifier, as in ArborDb 1.0.
//!
//! In memory, one [`TableState`] stands for each table that a handle was opened on:
//! every handle and every transaction on the table share it.
//! A [`Table`](crate::Table) holds the [`Binding`] of the name that it was opened on, which leads to the table
//! that has the name, or to the first one that takes it, and to that table alone from then on,
//! whatever name it is given: once it is deleted, each call of the handle fails.
//! A [`TableMap`] holds the bindings by name, and a write transaction writes a [`Target`]:
//! a table of the database, or one that it creates.
//!
//! A commit that creates, renames or deletes a table changes all this under the version lock of the database,
//! which each transaction shares to read it as it begins (see [`DbInner`](crate::db::DbInner)).

mod binding;
mod functions;
mod id;
mod map;
mod names;
mod state;
mod target;

pub(crate) use self::{
    binding::Binding,
    functions::{check_name, delete, find, list, record},
    id::TableId,
    map::TableMap,
    names::TableNames,
    state::TableState,
    target::Target,
};

#[cfg(feature = "entry-timestamps")]
pub(crate) use self::state::TableRef;

#[cfg(test)]
pub(crate) use self::map::HeldNames;
