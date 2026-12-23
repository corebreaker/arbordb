//! Deprecated items that the attributes of a definition name, and that it does not allow.

#![deny(deprecated)]

use arbordb::AData;

#[allow(deprecated)]
mod old {
    #[deprecated]
    #[derive(arbordb::AData)]
    pub struct Config {
        pub id: i64,
    }

    impl From<super::Config> for Config {
        fn from(config: super::Config) -> Self {
            Self {
                id: config.0,
            }
        }
    }

    impl From<Config> for super::Config {
        fn from(config: Config) -> Self {
            Self(config.id)
        }
    }

    #[deprecated]
    pub fn one() -> i64 {
        1
    }
}

#[derive(AData)]
struct Record {
    #[arbor(default = "old::one")]
    id: i64,
}

/// A type that bears the name of the deprecated one that it is stored as.
#[derive(AData, Clone)]
#[arbor(from = "old::Config", into = "old::Config")]
struct Config(i64);

fn main() {}
