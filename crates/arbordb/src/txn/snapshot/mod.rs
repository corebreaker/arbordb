//! What a snapshot of the database holds for its reads, each of which goes to one table.
//!
//! It holds it in two parts: what its tables share ([`SnapshotState`]), as the transaction of the engine
//! and the principal that it reads as, and what it keeps of one table from a read to the next ([`TableReads`]),
//! as the handle of its data and the checks that it passed.
//!
//! The primitives of the reads ([`Grab`](super::grab::Grab)) are written once, over both parts ([`SnapshotTable`]):
//! for the table of a [`ReadTxn`](super::ReadTxn), and for one that a link leads to, whichever transaction reads by it.

mod snapshot_table;
mod state;
mod table_reads;

pub(super) use self::{snapshot_table::SnapshotTable, state::SnapshotState, table_reads::TableReads};
