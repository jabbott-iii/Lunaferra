//! Userdata: a host's Rust value in the heap, with a metatable of its own and user values that
//! hold Lua values for it. It is a module of its own because a userdata is the one kind of object
//! whose contents the VM never reads: scripts reach it only through its metatable, and the heap
//! counts only the references it holds, never the host's value.
//!
//! As in Lua 5.5, a userdata has a fixed number of user values, set when it is made, each `nil` at
//! first. A host keeps the Lua values its Rust value needs there, rather than as handles inside
//! the Rust value, because the loop collector sees a user value and can't see a handle
//! (ADR-0034).

use std::any::Any;
use std::mem;
use std::rc::Rc;

use crate::meter;
use crate::{Arenas, Error, Handle, Heap, Object, Value};

/// The bytes each user value of a userdata counts: a [`Value`].
const USER_VALUE_CHARGE: u64 = 16;

/// A userdata: the host's value, the metatable it has of its own, and its user values.
#[derive(Debug)]
pub(crate) struct Userdata {
    /// The host's value, which the VM never reads, and which the heap doesn't count.
    pub(crate) data: Rc<dyn Any>,
    /// The metatable, a counted reference, or `None`.
    pub(crate) metatable: Option<Handle>,
    /// The user values, a number fixed when the userdata was made, each a counted reference.
    pub(crate) user_values: Box<[Value]>,
}

impl Object for Userdata {
    /// The slot that holds a userdata takes 64 bytes on a 64-bit target, and fewer on a 32-bit one.
    /// Its user values count on top of this.
    const CHARGE: u64 = 64;
}

impl Userdata {
    /// Returns the bytes the userdata's user values count: 16 for each.
    pub(crate) fn parts_charge(&self) -> u64 {
        meter::charge(self.user_values.len(), USER_VALUE_CHARGE)
    }

    /// Returns every value the userdata holds a counted reference to: its metatable, then its user
    /// values, in order.
    pub(crate) fn references(&self) -> impl Iterator<Item = Value> + '_ {
        self.metatable
            .map(Value::Table)
            .into_iter()
            .chain(self.user_values.iter().copied())
    }
}

impl Heap {
    /// Returns a new userdata that holds `data`, the host's value, with `user_values` user values,
    /// each `nil`, and no metatable, as a counted reference that the caller owns. The heap never
    /// reads `data`; [`Heap::userdata`] gives it back, and freeing the userdata drops it.
    ///
    /// A userdata counts 64 bytes, and 16 for each user value. The host's value isn't counted, as
    /// a native function's closure isn't, since its size depends on the target.
    ///
    /// # Errors
    ///
    /// Returns [`Error::OutOfMemory`] when the system refuses an allocation, or the userdata's
    /// arena already holds `u32::MAX` userdata.
    ///
    /// # Example
    ///
    /// ```
    /// use std::rc::Rc;
    ///
    /// use lunaferra_vm::{Arenas, Error, Heap, Value};
    ///
    /// # fn main() -> Result<(), Error> {
    /// let mut heap = Heap::with_seed(1);
    /// let userdata = heap.create_userdata(Rc::new(String::from("window")), 1)?;
    /// assert_eq!(userdata.type_name(), "userdata");
    /// assert_eq!(heap.bytes(), 64 + 16);
    /// if let Value::Userdata(handle) = userdata {
    ///     let data = heap.userdata(handle)?;
    ///     assert_eq!(data.downcast_ref::<String>().map(String::as_str), Some("window"));
    ///     assert_eq!(heap.user_value(handle, 0)?, Some(Value::Nil));
    ///     assert_eq!(heap.user_value(handle, 1)?, None);
    /// }
    /// heap.release(userdata)?;
    /// assert_eq!(heap.bytes(), 0);
    /// # Ok(())
    /// # }
    /// ```
    pub fn create_userdata(&mut self, data: Rc<dyn Any>, user_values: u16) -> Result<Value, Error> {
        let len = usize::from(user_values);
        let mut values = Vec::new();
        self.make_room(Userdata::CHARGE.saturating_add(meter::charge(len, USER_VALUE_CHARGE)))
            .and_then(|()| values.try_reserve_exact(len).map_err(Error::from))
            .and_then(|()| {
                values.resize(len, Value::Nil);
                let userdata = Userdata {
                    data,
                    metatable: None,
                    user_values: values.into_boxed_slice(),
                };
                let charge = userdata.parts_charge();
                self.userdata
                    .insert(userdata, &mut self.meter)
                    .map(|handle| {
                        self.meter.charge(charge);
                        Value::Userdata(handle)
                    })
            })
    }

    /// Returns the host's value that the userdata `handle` names holds.
    ///
    /// # Errors
    ///
    /// Returns [`Error::StaleHandle`] when `handle` names no live userdata.
    pub fn userdata(&self, handle: Handle) -> Result<&Rc<dyn Any>, Error> {
        self.userdata.get(handle).map(|userdata| &userdata.data)
    }

    /// Returns user value `n`, counted from 0, of the userdata `handle` names, without a counted
    /// reference of its own, or `None` when the userdata has no user value `n`, as
    /// `lua_getiuservalue` reports one it lacks.
    ///
    /// # Errors
    ///
    /// Returns [`Error::StaleHandle`] when `handle` names no live userdata.
    pub fn user_value(&self, handle: Handle, n: u16) -> Result<Option<Value>, Error> {
        self.userdata
            .get(handle)
            .map(|userdata| userdata.user_values.get(usize::from(n)).copied())
    }

    /// Sets user value `n`, counted from 0, of the userdata `handle` names to `value`, which the
    /// userdata then holds a counted reference to, and returns `true`; or returns `false` and
    /// changes nothing when the userdata has no user value `n`, as `lua_setiuservalue` does.
    ///
    /// # Errors
    ///
    /// Returns [`Error::StaleHandle`] when `handle` names no live userdata, or `value` names no
    /// live object.
    pub fn set_user_value(&mut self, handle: Handle, n: u16, value: Value) -> Result<bool, Error> {
        let index = usize::from(n);
        self.userdata
            .get(handle)
            .map(|userdata| index < userdata.user_values.len())
            .and_then(|has| {
                if !has {
                    return Ok(false);
                }
                self.increment(value).and_then(|()| {
                    // The userdata was just found live, with a user value `n`.
                    let old = self.userdata.get_mut(handle).map(|userdata| {
                        userdata
                            .user_values
                            .get_mut(index)
                            .map_or(Value::Nil, |place| mem::replace(place, value))
                    });
                    old.and_then(|old| self.release(old)).map(|()| true)
                })
            })
    }

    /// Gives the userdata `userdata` the metatable `metatable`, whose counted reference the caller
    /// has made, and marks it for finalization when the metatable has `__gc`, as
    /// [`Heap::set_metatable`] does for a table. A userdata is never weak.
    pub(crate) fn set_userdata_metatable(
        &mut self,
        userdata: Handle,
        metatable: Option<Handle>,
    ) -> Result<(), Error> {
        let object = crate::meta::Marked::Userdata(userdata);
        // The room for a mark comes first, so that a refused allocation changes nothing.
        let gc = metatable.map_or(Ok(false), |metatable| self.has_gc(metatable));
        let marking = gc.and_then(|gc| {
            if gc {
                self.mark_room(object)
            } else {
                Ok(false)
            }
        });
        marking.and_then(|marking| {
            self.userdata
                .get_mut(userdata)
                .map(|place| mem::replace(&mut place.metatable, metatable))
                .and_then(|old| self.release(old.map_or(Value::Nil, Value::Table)))
                .and_then(|()| if marking { self.mark(object) } else { Ok(()) })
        })
    }
}

#[cfg(test)]
mod tests {
    use std::mem::size_of;

    use super::*;

    #[test]
    fn a_user_value_takes_no_more_than_its_charge() {
        assert!(size_of::<Value>() as u64 <= USER_VALUE_CHARGE);
    }
}
