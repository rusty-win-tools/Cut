//! Cut's transcript, reversible timeline and no-overwrite project format.
#[path = r"..\..\..\src"]
mod cut {
    pub mod edit;
    pub mod files;
    pub mod transcript;
}
pub use cut::{edit, files, transcript};
