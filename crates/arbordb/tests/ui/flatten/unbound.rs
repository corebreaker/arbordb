//! Generic types that flatten a type which depends on their parameter, but whose bounds do not say that it merges:
//! each is refused where it is defined, whatever the parameter is where it is used.
//! The derive asks a parameter that is flattened itself to be `AFlatten`; the bounds must ask it of any other type.

use arbordb::{
    access::{Reader, Writer},
    data::AFlatten,
    path::VPath,
    AData,
    AdbResult,
};

/// A box around a `T`, stored as the `T` is: it merges where the `T` does.
struct Boxed<T>(Box<T>);

impl<T: AData> AData for Boxed<T> {
    type Mut<'t> = T::Mut<'t>;
    type Ref<'t> = T::Ref<'t>;

    fn store<W: Writer>(&self, writer: &W, at: &VPath) -> AdbResult<()> {
        self.0.store(writer, at)
    }

    fn load<R: Reader>(reader: &R, at: &VPath) -> AdbResult<Self> {
        Ok(Self(Box::new(T::load(reader, at)?)))
    }
}

impl<T: AFlatten> AFlatten for Boxed<T> {}

/// A struct that flattens its parameter in a box, and asks the parameter to be `AData` alone.
#[derive(AData)]
struct Envelope<T> {
    id:    i64,
    #[arbor(flatten)]
    inner: Boxed<T>,
}

/// A kind of record, which chooses what its records flatten, and says only that it is `AData`.
trait Kind {
    type Meta: AData;
}

/// A struct variant that flattens what its kind chooses.
#[derive(AData)]
#[arbor(bound = "K: Kind")]
enum Record<K: Kind> {
    Dated {
        id:   i64,
        #[arbor(flatten)]
        meta: K::Meta,
    },
}

/// A struct that flattens a list of its parameter, which no bound makes merge.
#[derive(AData)]
struct Listed<T> {
    id:    i64,
    #[arbor(flatten)]
    items: Vec<T>,
}

fn main() {}
