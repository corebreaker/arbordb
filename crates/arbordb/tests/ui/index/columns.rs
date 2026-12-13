//! Index columns that name a field with no vnode of its own: one that `skip` or `skip_store` never stores,
//! or a flattened one, whose fields are stored in the object of the struct, where no vnode bears its name.
//! An index would read `Null` there for every entity: each such column is refused where it is written,
//! all of them at once, as is one that names a field of the flattened struct, which is no field of the struct.

use arbordb::AData;

/// A struct that `Account` flattens.
#[derive(AData)]
struct Audit {
    created: i64,
}

/// A struct whose indexes name each of its fields, the first one alone stored at its name.
#[derive(AData)]
#[arbor(index(name = "by_name", columns(name)))]
#[arbor(index(name = "by_sessions", columns(sessions)))]
#[arbor(index(name = "by_name_cache", columns(name, cache desc)))]
#[arbor(index(name = "by_audit", columns(audit), unique(nulls-not-distinct)))]
#[arbor(index(name = "by_created", columns(created)))]
struct Account {
    name:     String,
    #[arbor(skip)]
    sessions: u32,
    #[arbor(skip_store, default)]
    cache:    u32,
    #[arbor(flatten)]
    audit:    Audit,
}

fn main() {}
