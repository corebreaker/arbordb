//! The storage engine stays out of the public API: a program that uses ArborDb names none of its types,
//! so that a release may take another version of the engine with no change for it.
//!
//! An impl of a public trait for a public type is public wherever it stands, even in a private module.
//! `AdbError` once implemented `From` for the errors of the engine: a program could turn one into an `AdbError` by `?`,
//! with the version of the engine that ArborDb had alone, and would stop compiling with the next one
//! (the case under `tests/ui/engine`).

#[test]
fn an_error_of_the_engine_becomes_none_of_arbordb_in_a_program() {
    trybuild::TestCases::new().compile_fail("tests/ui/engine/*.rs");
}
