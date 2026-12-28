//! Secondary indexes: declare one on a type, create + back-fill in one call, and
//! query it — empty-prefix (all, in index order), a prefix on the leading column,
//! an exact match on the full column tuple, a range of the next column, and the last one
//! of its order — then count what a query finds, and tell where each value stands,
//! or which one it is, with none of them loaded.
//!
//! Run with: `cargo run --example indexed --features derive`

use arbordb::{data::Scalar, AData, AdbResult, ArborDb};

#[derive(AData, Debug, Clone, PartialEq)]
#[arbor(index(name = "by_city_age", columns(city, age)))]
struct User {
    name: String,
    city: String,
    age:  i64,
}

fn main() -> AdbResult<()> {
    let db = ArborDb::create_in_memory()?;
    let users = db.open_table("users")?;

    // Create + back-fill every index the type declares, scoped to `users/*`.
    users.create_indexes::<User>("users/*")?;

    {
        let w = users.write()?;
        for (id, name, city, age) in [
            ("1", "Alice", "paris", 30),
            ("2", "Bob", "lyon", 25),
            ("3", "Carol", "paris", 40),
        ] {
            let user = User {
                name: String::from(name),
                city: String::from(city),
                age,
            };

            w.store::<User>(&format!("users/{id}"), &user)?;
        }
        w.commit()?;
    }

    let r = users.read()?;

    // Everyone, in index order — by city, then age (an empty prefix matches all).
    let all: Vec<(String, i64)> = r
        .find::<User>("by_city_age", &[])?
        .into_iter()
        .map(|u| (u.city, u.age))
        .collect();
    println!("all: {all:?}");

    // Residents of Paris, ordered by age (a one-column prefix on the composite).
    let paris: Vec<(String, i64)> = r
        .find::<User>("by_city_age", &[Scalar::Str(String::from("paris"))])?
        .into_iter()
        .map(|u| (u.name, u.age))
        .collect();
    println!("paris: {paris:?}");

    // An exact match on the full column tuple.
    let exact = r.find::<User>("by_city_age", &[Scalar::Str(String::from("lyon")), Scalar::I64(25)])?;
    println!("lyon@25: {:?}", exact.iter().map(|u| &u.name).collect::<Vec<_>>());

    // Those of Paris in their thirties (a range of the column that follows the prefix), then the oldest of them all.
    let in_paris = || r.query("by_city_age").prefixed(&[Scalar::Str(String::from("paris"))]);
    let thirties: Vec<User> = in_paris().range(Scalar::I64(30)..Scalar::I64(40)).run()?;
    println!(
        "in their thirties: {:?}",
        thirties.iter().map(|u| &u.name).collect::<Vec<_>>()
    );

    let oldest: Vec<User> = in_paris().reversed().limit(1).run()?;
    println!("the oldest: {:?}", oldest.iter().map(|u| &u.name).collect::<Vec<_>>());

    // The residents of Paris again, with none of them loaded: how many they are, then one field of each.
    println!("in paris: {}", in_paris().count()?);

    for path in in_paris().run_paths()? {
        println!("{path}: {:?}", r.get_as::<String>(&path, "name")?);
    }

    // Each of them with the values of its columns, from the index alone.
    for entry in in_paris().run_entries()? {
        println!("{} is {}: {:?}", entry.key(), entry.path(), entry.columns());
    }

    // The key of each, by which a read finds it again, wherever it is moved meanwhile.
    for key in in_paris().run_keys()? {
        println!("{key}: {:?}", r.get_as::<String>(key, "name")?);
    }

    Ok(())
}
