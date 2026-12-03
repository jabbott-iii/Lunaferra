//! `lunaferra-package` will organize Lunaferra code into packages, the way Cargo organizes Rust
//! code: it will read package manifests, lock files, and config files, resolve versions, and build
//! the module graph, as the [package spec] describes.
//!
//! The crate holds no code yet. Its version 0.1.0 only reserves its name on crates.io. Task M14.1
//! of the [roadmap], which builds the manifest and config files, starts it.
//!
//! [package spec]: https://github.com/jabbott-iii/Lunaferra/blob/main/docs/specs/package.md
//! [roadmap]: https://github.com/jabbott-iii/Lunaferra/blob/main/docs/roadmap.md
