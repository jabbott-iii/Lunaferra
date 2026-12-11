//! The libraries a state opens: [`Libraries`], the set of flags a host grants them with, and the
//! function that opens a set of them in a VM. They are a module of their own because they are the
//! sandbox spec's allowlist, the one place that decides what a script can reach (ADR-0014: the VM
//! is the sandbox).

use std::fmt;
use std::ops::{BitOr, Sub};
use std::rc::Rc;

use lunaferra_stdlib::{
    FileAccess, Loader, Os, open_base, open_coroutine, open_debug, open_io, open_list, open_math,
    open_os, open_package, open_require, open_set, open_string, open_table, open_tuple, open_utf8,
};
use lunaferra_vm::{Error, Vm};

/// The libraries a state opens, as a set of flags, one for each library, which `|` combines and
/// `-` takes apart (ADR-0074: libraries granted with a set of flags, beside one file access policy
/// and a loader).
///
/// [`Options::libraries`] sets a state's, and [`Libraries::SAFE`] is the default: the libraries
/// that only compute, and the time functions of `os`. [`Libraries::ALL`] adds those that reach
/// outside the state, `io`, the rest of `os`, `package`, and `debug`, and precompiled chunks.
/// Every state has `require`, which finds the modules the host added, granted or not; `PACKAGE`
/// adds the searchers that find the rest (ADR-0036: modules a host adds for `require`). No two
/// flags grant the same function, so a state has exactly the functions of the flags it was given.
///
/// What `io`, `dofile`, `loadfile`, and the file functions of `os` reach is the
/// [`Options::file_access`] policy, and what `package` loads is [`Options::loader`], or else that
/// policy, so granting [`Libraries::IO`] or [`Libraries::PACKAGE`] alone reaches no file.
///
/// ```
/// use lunaferra::{Error, FileAccess, Libraries, Lua, Options};
///
/// /// The safe set without coroutines, for scripts a host runs to their end in one call.
/// const RULES: Libraries = Libraries::SAFE.difference(Libraries::COROUTINE);
///
/// # fn main() -> Result<(), Error> {
/// let mut lua = Lua::new(Options::default().libraries(RULES))?;
/// let granted: (bool, bool) = lua.load("return string != nil, coroutine != nil").eval()?;
/// assert_eq!(granted, (true, false));
///
/// let options = Options::default()
///     .libraries(Libraries::SAFE | Libraries::IO)
///     .file_access(FileAccess::NoFiles);
/// let mut lua = Lua::new(options)?;
/// let granted: (bool, bool) = lua.load("return io != nil, debug != nil").eval()?;
/// assert_eq!(granted, (true, false));
///
/// let mut lua = Lua::new(Options::default().libraries(Libraries::MATH))?;
/// let granted: (bool, bool, bool) =
///     lua.load("return math != nil, print != nil, require != nil").eval()?;
/// assert_eq!(granted, (true, false, true));
/// assert_eq!(
///     format!("{:?}", Libraries::MATH | Libraries::UTF8),
///     "Libraries(MATH | UTF8)"
/// );
/// # Ok(())
/// # }
/// ```
///
/// [`Options::libraries`]: crate::Options::libraries
/// [`Options::file_access`]: crate::Options::file_access
/// [`Options::loader`]: crate::Options::loader
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Libraries(u16);

impl Libraries {
    /// No library: a state with only `require`, which finds the modules the host added.
    pub const NONE: Self = Self(0);
    /// The base library: `print`, `pcall`, `load`, `tostring`, and the other functions of §6.1
    /// of the Lua 5.5 manual, with `_G` and `_VERSION`, but without `dofile` and `loadfile`, which
    /// read files and come with [`Libraries::IO`]. `load` reads source text only, unless the state
    /// has [`Libraries::BINARY_CHUNKS`].
    pub const BASE: Self = Self(1);
    /// The `string` library, and the metatable that makes its functions methods of every string.
    /// `string.dump` is there only with [`Libraries::BINARY_CHUNKS`].
    pub const STRING: Self = Self(1 << 1);
    /// The `table` library.
    pub const TABLE: Self = Self(1 << 2);
    /// The `list` library, and the metatable that makes its functions methods of every list.
    pub const LIST: Self = Self(1 << 3);
    /// The `tuple` library, and the metatable that makes its functions methods of every tuple.
    pub const TUPLE: Self = Self(1 << 4);
    /// The `set` library, and the metatable that makes its functions methods of every set.
    pub const SET: Self = Self(1 << 5);
    /// The `math` library.
    pub const MATH: Self = Self(1 << 6);
    /// The `utf8` library.
    pub const UTF8: Self = Self(1 << 7);
    /// The `coroutine` library.
    pub const COROUTINE: Self = Self(1 << 8);
    /// The time functions of `os`, which only read the state's clock: `os.clock`, `os.date`,
    /// `os.difftime`, and `os.time`.
    pub const OS_TIME: Self = Self(1 << 9);
    /// The rest of `os`, which reaches outside the state: `os.execute`, `os.exit`, `os.getenv`,
    /// `os.remove`, `os.rename`, `os.setlocale`, and `os.tmpname`. Its files are those the
    /// [`Options::file_access`](crate::Options::file_access) policy allows, and `os.exit` stops
    /// the script with [`Error::Exit`](crate::Error::Exit), which ends no process.
    pub const OS_SYSTEM: Self = Self(1 << 10);
    /// The `io` library, and the base functions `dofile` and `loadfile`, which reach the files that
    /// the [`Options::file_access`](crate::Options::file_access) policy allows. The standard
    /// files go through the host's sinks and input source.
    pub const IO: Self = Self(1 << 11);
    /// The `package` library, and the searchers with which `require` finds modules after the
    /// host's: in `package.preload`, and in the files that
    /// [`Options::loader`](crate::Options::loader), or else the
    /// [`Options::file_access`](crate::Options::file_access) policy, opens. No C module loads.
    pub const PACKAGE: Self = Self(1 << 12);
    /// The `debug` library, which reads and changes every local, upvalue, and metatable, so it
    /// breaks every other boundary between a script and its host.
    pub const DEBUG: Self = Self(1 << 13);
    /// Precompiled chunks: `load`, `dofile`, `loadfile`, and `require` read one where their mode
    /// allows it, and `string.dump` writes one. A host's own chunk reads as binary only when
    /// [`Chunk::mode`](crate::Chunk::mode) asks, whatever this flag says (ADR-0073).
    pub const BINARY_CHUNKS: Self = Self(1 << 14);
    /// The libraries on by default: the base, `string`, `table`, `list`, `tuple`, `set`, `math`,
    /// `utf8`, and `coroutine` libraries, and the time functions of `os`.
    pub const SAFE: Self = Self(Self::OS_SYSTEM.0 - 1);
    /// Every library, as the `lunaferra run` command gives the scripts its user runs: the
    /// [`Libraries::SAFE`] set, the rest of `os`, `io`, `package`, `debug`, and precompiled chunks.
    pub const ALL: Self = Self((Self::BINARY_CHUNKS.0 << 1) - 1);

    /// Returns the libraries of `self` and of `other`, as `self | other` does.
    #[must_use]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// Returns the libraries of `self` that aren't in `other`, as `self - other` does.
    #[must_use]
    pub const fn difference(self, other: Self) -> Self {
        Self(self.0 & !other.0)
    }

    /// Returns whether `self` holds every library of `other`.
    #[must_use]
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }
}

impl Default for Libraries {
    /// Returns [`Libraries::SAFE`].
    fn default() -> Self {
        Self::SAFE
    }
}

impl BitOr for Libraries {
    type Output = Self;

    /// Returns the libraries of both sets.
    fn bitor(self, other: Self) -> Self {
        self.union(other)
    }
}

impl Sub for Libraries {
    type Output = Self;

    /// Returns the libraries of `self` that aren't in `other`.
    fn sub(self, other: Self) -> Self {
        self.difference(other)
    }
}

/// Each flag with its name, in the order of their bits.
const NAMES: [(Libraries, &str); 15] = [
    (Libraries::BASE, "BASE"),
    (Libraries::STRING, "STRING"),
    (Libraries::TABLE, "TABLE"),
    (Libraries::LIST, "LIST"),
    (Libraries::TUPLE, "TUPLE"),
    (Libraries::SET, "SET"),
    (Libraries::MATH, "MATH"),
    (Libraries::UTF8, "UTF8"),
    (Libraries::COROUTINE, "COROUTINE"),
    (Libraries::OS_TIME, "OS_TIME"),
    (Libraries::OS_SYSTEM, "OS_SYSTEM"),
    (Libraries::IO, "IO"),
    (Libraries::PACKAGE, "PACKAGE"),
    (Libraries::DEBUG, "DEBUG"),
    (Libraries::BINARY_CHUNKS, "BINARY_CHUNKS"),
];

impl fmt::Debug for Libraries {
    /// Writes the names of the flags the set holds, as `Libraries(MATH | UTF8)`, or
    /// `Libraries(NONE)`.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names: Vec<&str> = NAMES
            .iter()
            .filter(|&&(flag, _)| self.contains(flag))
            .map(|&(_, name)| name)
            .collect();
        let names = if names.is_empty() {
            "NONE".to_owned()
        } else {
            names.join(" | ")
        };
        write!(formatter, "Libraries({names})")
    }
}

/// An opener of a library that needs nothing but the VM.
type Open = fn(&mut Vm) -> Result<(), Error>;

/// The libraries that need nothing but the VM, with the flag that grants each, in the order a
/// state opens them.
const COMPUTING: [(Libraries, Open); 9] = [
    (Libraries::BASE, open_base),
    (Libraries::STRING, open_string),
    (Libraries::TABLE, open_table),
    (Libraries::LIST, open_list),
    (Libraries::TUPLE, open_tuple),
    (Libraries::SET, open_set),
    (Libraries::MATH, open_math),
    (Libraries::UTF8, open_utf8),
    (Libraries::COROUTINE, open_coroutine),
];

/// Puts in `vm` the libraries of `libraries`, in the order the base, `string`, `table`, `list`,
/// `tuple`, `set`, `math`, `utf8`, `coroutine`, `os`, `io`, `package`, and `debug` libraries come
/// in, and `require` alone when `package` isn't one of them. `files` is the policy of every
/// function that names a file, and `loader` opens `package`'s modules, or `files` when it is
/// `None`. The VM's clock must be set first, since `os` has `os.clock` and `os.time` only with
/// one.
pub(crate) fn open(
    vm: &mut Vm,
    libraries: Libraries,
    files: FileAccess,
    loader: Option<Rc<dyn Loader>>,
) -> Result<(), Error> {
    // The switch comes before the string library, which has `dump` only with it.
    vm.set_binary_chunks(libraries.contains(Libraries::BINARY_CHUNKS));
    COMPUTING
        .iter()
        .filter(|&&(flag, _)| libraries.contains(flag))
        .try_for_each(|&(_, open)| open(vm))
        .and_then(|()| os(libraries).map_or(Ok(()), |os| open_os(vm, os, files.clone())))
        .and_then(|()| {
            if libraries.contains(Libraries::IO) {
                open_io(vm, files.clone())
            } else {
                Ok(())
            }
        })
        .and_then(|()| {
            if libraries.contains(Libraries::PACKAGE) {
                open_package(vm, loader.unwrap_or_else(|| Rc::new(files)))
            } else {
                open_require(vm)
            }
        })
        .and_then(|()| {
            if libraries.contains(Libraries::DEBUG) {
                open_debug(vm)
            } else {
                Ok(())
            }
        })
}

/// Returns the part of `os` that `libraries` grant, or `None` when they grant neither.
const fn os(libraries: Libraries) -> Option<Os> {
    match (
        libraries.contains(Libraries::OS_TIME),
        libraries.contains(Libraries::OS_SYSTEM),
    ) {
        (false, false) => None,
        (true, false) => Some(Os::Time),
        (false, true) => Some(Os::System),
        (true, true) => Some(Os::All),
    }
}
