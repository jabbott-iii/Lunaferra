//! The host's API described once: [`Api`], which lists the functions, constants, modules, and
//! userdata types a host gives scripts, each with its name and doc comment, and each function with
//! its parameters' names and the Lunaferra types of its parameters and results (ADR-0035). It is a
//! module of its own because the one description serves several readers: [`Lua::install`] makes
//! its bindings in a state, and the declaration file (M6.12) and strict mode (M4.6) will read it.

use std::any::TypeId;
use std::fmt;
use std::rc::Rc;

use crate::function::{Run, create_raw, raw};
use crate::state::create_table;
use crate::userdata::{self, UserData};
use crate::{Context, Error, FromLuaMulti, IntoLua, IntoLuaMulti, Lua, Table, Type, Types, Value};

/// What a constant does in a state: makes its value there.
type Make = dyn Fn(&mut Lua) -> Result<Value, Error>;

/// A description of what a host gives scripts: functions, constants, modules, and userdata types,
/// each with its name and doc comment (ADR-0035: the host's API described once).
///
/// A function's parameter and result types come from its Rust signature, through
/// [`TypeInfoMulti`](crate::TypeInfoMulti), and [`Api::params`] names its parameters.
/// [`Lua::install`] makes the bindings in a state: each function, constant, and module as a
/// global, and each userdata type's metatable. One `Api` installs in any number of states. The
/// same description is meant to write the declaration file that the type checker and the language
/// server read (M6.12), and to give strict mode the names of the host's globals (M4.6);
/// [`Api::items`] reads it.
///
/// Each builder method adds an item at the end and returns the `Api`, and [`Api::doc`] and
/// [`Api::params`] describe the item added last. An item with the name of an earlier function,
/// constant, or module replaces it, and a userdata type replaces the same type added before.
///
/// ```
/// use lunaferra::{Api, Error, Lua, Options, UserData, UserDataMethods};
///
/// struct Point {
///     x: f64,
///     y: f64,
/// }
///
/// impl UserData for Point {
///     const NAME: &'static str = "Point";
///
///     fn add_methods(methods: &mut UserDataMethods<Self>) {
///         methods.add_method("length", |_, point, ()| Ok(point.x.hypot(point.y)));
///     }
/// }
///
/// # fn main() -> Result<(), Error> {
/// let api = Api::new()
///     .function("greet", |_, name: String| Ok(format!("hello, {name}")))
///     .doc("Returns a greeting for `name`.")
///     .params(["name"])
///     .constant("VERSION", "1.0")
///     .doc("The host's version.")
///     .module(
///         "geometry",
///         Api::new()
///             .function("point", |_, (x, y): (f64, f64)| Ok(Point { x, y }))
///             .doc("Returns the point (`x`, `y`).")
///             .params(["x", "y"]),
///     )
///     .doc("Points and the operations on them.")
///     .userdata::<Point>()
///     .doc("A point in the plane.");
///
/// let mut lua = Lua::new(Options::default())?;
/// lua.install(&api)?;
/// let greeting: String = lua.load("return greet('world')").eval()?;
/// assert_eq!(greeting, "hello, world");
/// let length: f64 = lua.load("return geometry.point(3.0, 4.0):length()").eval()?;
/// assert_eq!(length, 5.0);
/// # Ok(())
/// # }
/// ```
#[derive(Clone, Debug, Default)]
pub struct Api {
    /// The items, in the order they were added.
    items: Vec<Item>,
}

impl Api {
    /// Returns a description with nothing in it.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds the function `name`, which runs `function`, a Rust function, as
    /// [`Lua::create_function`] describes: it gets its call's [`Context`] and its arguments
    /// converted into `A`, and its results are converted from `R`. The function's parameter types
    /// are `A`'s and its result types `R`'s, as [`TypeInfoMulti`](crate::TypeInfoMulti) gives
    /// them.
    ///
    /// Each state the `Api` is installed in gets a function of its own, and every one of them
    /// runs the same `function`, so what its closure captures is shared between states.
    #[must_use]
    pub fn function<A, R, F>(self, name: &str, function: F) -> Self
    where
        A: FromLuaMulti,
        R: IntoLuaMulti,
        F: Fn(&mut Context<'_>, A) -> Result<R, Error> + 'static,
    {
        let signature = Signature {
            param_names: Vec::new(),
            params: A::type_info_multi(),
            results: R::type_info_multi(),
        };
        self.add(
            name,
            Kind::Function {
                signature,
                function: Rc::from(raw(function)),
            },
        )
    }

    /// Adds the constant `name`, a global set to `value` in each state the `Api` is installed in,
    /// converted there from a clone of `value`, so a `Vec` becomes a new list in each. Its type
    /// is `T`'s, as [`TypeInfo`](crate::TypeInfo) gives it. A script can still assign the global,
    /// as it can any other.
    #[must_use]
    pub fn constant<T>(self, name: &str, value: T) -> Self
    where
        T: IntoLua + Clone + 'static,
    {
        let make: Rc<Make> = Rc::new(move |lua| value.clone().into_lua(lua));
        self.add(
            name,
            Kind::Constant {
                ty: T::type_info(),
                make,
            },
        )
    }

    /// Adds the module `name`: a global set to a new table that holds what `api` describes, its
    /// functions, constants, and modules under their names, in each state the `Api` is installed
    /// in. A userdata type in `api` is installed as one in the `Api` is.
    #[must_use]
    pub fn module(self, name: &str, api: Self) -> Self {
        self.add(name, Kind::Module(api))
    }

    /// Adds the userdata type `T`, under its [`NAME`](UserData::NAME): installing the `Api` builds
    /// the type's metatable in the state, as making the type's first value there would, and sets no
    /// global. Scripts get the type's values from the host's functions, and a function that makes
    /// one, such as `Point.new`, goes in a module.
    #[must_use]
    pub fn userdata<T: UserData>(self) -> Self {
        self.add(
            T::NAME,
            Kind::UserData {
                id: TypeId::of::<T>(),
                prepare: prepare::<T>,
            },
        )
    }

    /// Gives the item added last the doc comment `doc`, in place of any it had. With no item yet,
    /// it changes nothing.
    #[must_use]
    pub fn doc(mut self, doc: &str) -> Self {
        if let Some(item) = self.items.last_mut() {
            item.doc = Some(doc.to_owned());
        }
        self
    }

    /// Names the parameters of the function added last, in order, in place of any names it had.
    /// When the item added last isn't a function, or there is none, it changes nothing.
    #[must_use]
    pub fn params<'a>(mut self, names: impl IntoIterator<Item = &'a str>) -> Self {
        if let Some(Item {
            kind: Kind::Function { signature, .. },
            ..
        }) = self.items.last_mut()
        {
            signature.param_names = names.into_iter().map(str::to_owned).collect();
        }
        self
    }

    /// Returns the items, in the order they were added.
    ///
    /// ```
    /// use lunaferra::{Api, ItemKind, Type, Types};
    ///
    /// let api = Api::new()
    ///     .function("area", |_, (width, height): (i64, i64)| Ok(width * height))
    ///     .doc("Returns the area of a rectangle.")
    ///     .params(["width", "height"]);
    /// let area = &api.items()[0];
    /// assert_eq!((area.name(), area.doc()), ("area", Some("Returns the area of a rectangle.")));
    /// match area.kind() {
    ///     ItemKind::Function(signature) => {
    ///         assert_eq!(signature.param_names, ["width", "height"]);
    ///         assert_eq!(signature.params, Types::new(vec![Type::Integer, Type::Integer], None));
    ///         assert_eq!(signature.results, Types::new(vec![Type::Integer], None));
    ///     }
    ///     other => panic!("expected a function, got {other:?}"),
    /// }
    /// ```
    #[must_use]
    pub fn items(&self) -> &[Item] {
        &self.items
    }

    /// Adds the item `name` of the kind `kind` at the end, in place of an earlier item it
    /// replaces.
    fn add(mut self, name: &str, kind: Kind) -> Self {
        let item = Item {
            name: name.to_owned(),
            doc: None,
            kind,
        };
        self.items.retain(|earlier| earlier.key() != item.key());
        self.items.push(item);
        self
    }
}

/// One thing an [`Api`] gives scripts: a function, a constant, a module, or a userdata type, with
/// its name and doc comment.
#[derive(Clone)]
pub struct Item {
    /// The global's name, or the userdata type's [`NAME`](UserData::NAME).
    name: String,
    /// The doc comment.
    doc: Option<String>,
    /// What the item is, and what installing it makes.
    kind: Kind,
}

impl Item {
    /// Returns the item's name: a function's, a constant's, or a module's global, or a userdata
    /// type's [`NAME`](UserData::NAME).
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Returns the item's doc comment, which [`Api::doc`] gave it, if any.
    #[must_use]
    pub fn doc(&self) -> Option<&str> {
        self.doc.as_deref()
    }

    /// Returns what the item is, with a function's signature, a constant's type, or a module's
    /// description.
    #[must_use]
    pub fn kind(&self) -> ItemKind<'_> {
        match &self.kind {
            Kind::Function { signature, .. } => ItemKind::Function(signature),
            Kind::Constant { ty, .. } => ItemKind::Constant(ty),
            Kind::Module(api) => ItemKind::Module(api),
            Kind::UserData { .. } => ItemKind::UserData,
        }
    }

    /// Returns what an item that replaces this one has in common with it: the global it sets, or
    /// the userdata type it is.
    fn key(&self) -> Key<'_> {
        match &self.kind {
            Kind::UserData { id, .. } => Key::Type(*id),
            Kind::Function { .. } | Kind::Constant { .. } | Kind::Module(_) => {
                Key::Global(&self.name)
            }
        }
    }
}

impl fmt::Debug for Item {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Item")
            .field("name", &self.name)
            .field("doc", &self.doc)
            .field("kind", &self.kind())
            .finish()
    }
}

/// What an [`Item`] is, as [`Item::kind`] gives it.
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub enum ItemKind<'a> {
    /// A function, with its signature.
    Function(&'a Signature),
    /// A constant, with its type.
    Constant(&'a Type),
    /// A module, with the description of what it holds.
    Module(&'a Api),
    /// A userdata type, whose [`NAME`](UserData::NAME) is the item's name.
    UserData,
}

/// A function's parameters and results: their types, from its Rust signature, and the
/// parameters' names, from [`Api::params`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct Signature {
    /// The parameters' names, in order, as [`Api::params`] gave them: none until it does.
    pub param_names: Vec<String>,
    /// The parameters' types: those of the Rust type its arguments convert into.
    pub params: Types,
    /// The results' types: those of the Rust type its results convert from.
    pub results: Types,
}

/// What an item is, with what installing it makes in a state.
#[derive(Clone)]
enum Kind {
    /// A function: its signature, and the Rust function that each state's function runs.
    Function {
        /// The function's signature.
        signature: Signature,
        /// The Rust function, as the VM runs it.
        function: Rc<Run>,
    },
    /// A constant: its type, and what makes its value in a state.
    Constant {
        /// The constant's type.
        ty: Type,
        /// What makes its value.
        make: Rc<Make>,
    },
    /// A module, with the description of what its table holds.
    Module(Api),
    /// A userdata type: its type's ID, and what builds its metatable in a state.
    UserData {
        /// The ID of the type.
        id: TypeId,
        /// What builds its metatable.
        prepare: fn(&mut Lua) -> Result<(), Error>,
    },
}

/// What two items of one [`Api`] that replace each other share.
#[derive(PartialEq, Eq)]
enum Key<'a> {
    /// The name of the global a function, a constant, or a module sets.
    Global(&'a str),
    /// The userdata type.
    Type(TypeId),
}

/// Builds the metatable of the userdata type `T` in `lua`, unless it is already built.
fn prepare<T: UserData>(lua: &mut Lua) -> Result<(), Error> {
    userdata::metatable::<T, Lua>(lua).map(drop)
}

/// Installs `items` in `lua`, in order: each function, constant, and module as a field of `table`,
/// and each userdata type's metatable. It stops at the first that fails, and the ones before it
/// stay.
pub(crate) fn install(lua: &mut Lua, table: &Table, items: &[Item]) -> Result<(), Error> {
    items.iter().try_for_each(|item| {
        let name = item.name.as_str();
        match &item.kind {
            Kind::Function { function, .. } => {
                let function = Rc::clone(function);
                create_raw(lua, Box::new(move |shared, call| function(shared, call)))
                    .and_then(|function| table.raw_set(lua, name, function))
            }
            Kind::Constant { make, .. } => {
                make(lua).and_then(|value| table.raw_set(lua, name, value))
            }
            Kind::Module(api) => create_table(lua).and_then(|module| {
                install(lua, &module, &api.items).and_then(|()| table.raw_set(lua, name, module))
            }),
            Kind::UserData { prepare, .. } => prepare(lua),
        }
    })
}
