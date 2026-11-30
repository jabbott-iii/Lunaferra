//! Tests of the heap's counted slots through the crate's public API: handles, counts, freeing
//! without recursion, and the count of bytes, on a heap of test objects that stands in for the
//! values M2.3 adds.

use std::cell::Cell;
use std::rc::Rc;
use std::thread;

use lunaferra_testkit::{Config, Source};
use lunaferra_vm::{Arena, Arenas, Error, Handle, Meter, Object};

/// A counted reference to an object of the test heap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ref {
    Node(Handle),
    Leaf(Handle),
}

/// An object that holds counted references to other objects, and a name to tell it apart.
#[derive(Debug)]
struct Node {
    name: u32,
    refs: Vec<Ref>,
}

impl Object for Node {
    const CHARGE: u64 = 48;
}

/// An object that holds no reference, with a name to tell it apart.
#[derive(Debug)]
struct Leaf {
    name: u32,
}

impl Object for Leaf {
    const CHARGE: u64 = 24;
}

/// A heap of nodes and leaves, which records the name of each object it frees, in order.
#[derive(Debug, Default)]
struct Heap {
    nodes: Arena<Node>,
    leaves: Arena<Leaf>,
    meter: Meter,
    freed: Vec<u32>,
}

impl Heap {
    /// Inserts a node that takes over the references `refs`, and returns the reference to it.
    fn node(&mut self, name: u32, refs: Vec<Ref>) -> Ref {
        let node = Node { name, refs };
        Ref::Node(
            self.nodes
                .insert(node, &mut self.meter)
                .expect("the test heap is small"),
        )
    }

    /// Inserts a leaf, and returns the reference to it.
    fn leaf(&mut self, name: u32) -> Ref {
        let leaf = Leaf { name };
        Ref::Leaf(
            self.leaves
                .insert(leaf, &mut self.meter)
                .expect("the test heap is small"),
        )
    }

    /// Adds a reference to the object `reference` names.
    fn increment(&mut self, reference: Ref) -> Result<(), Error> {
        match reference {
            Ref::Node(handle) => self.nodes.increment(handle),
            Ref::Leaf(handle) => self.leaves.increment(handle),
        }
    }

    /// Returns the count of the object `reference` names.
    fn count(&self, reference: Ref) -> Result<u32, Error> {
        match reference {
            Ref::Node(handle) => self.nodes.count(handle),
            Ref::Leaf(handle) => self.leaves.count(handle),
        }
    }

    /// Returns the number of objects the heap holds.
    fn len(&self) -> usize {
        self.nodes.len() + self.leaves.len()
    }
}

impl Arenas for Heap {
    type Ref = Ref;

    fn decrement(&mut self, reference: Ref) -> Result<(), Error> {
        match reference {
            Ref::Node(handle) => self.nodes.decrement(handle),
            Ref::Leaf(handle) => self.leaves.decrement(handle),
        }
    }

    fn free_dying(&mut self) -> Result<bool, Error> {
        if let Some(node) = self.nodes.take_dying(&mut self.meter) {
            self.freed.push(node.name);
            for reference in node.refs {
                self.decrement(reference)?;
            }
            return Ok(true);
        }
        let leaf = self.leaves.take_dying(&mut self.meter);
        Ok(leaf.map(|leaf| self.freed.push(leaf.name)).is_some())
    }
}

#[test]
fn an_inserted_object_has_one_reference_and_its_charge() {
    let mut heap = Heap::default();
    let leaf = heap.leaf(1);
    let node = heap.node(2, vec![leaf]);
    assert_eq!(heap.count(node), Ok(1));
    assert_eq!(heap.count(leaf), Ok(1));
    assert_eq!(heap.meter.bytes(), 72);
    assert_eq!(heap.len(), 2);
}

#[test]
fn an_object_can_be_read_and_changed_through_its_handle() {
    let mut heap = Heap::default();
    let Ref::Node(node) = heap.node(1, Vec::new()) else {
        panic!("`Heap::node` returns a node");
    };
    heap.nodes.get_mut(node).unwrap().name = 7;
    assert_eq!(heap.nodes.get(node).unwrap().name, 7);
}

#[test]
fn a_stale_handle_returns_the_internal_error() {
    let mut heap = Heap::default();
    let Ref::Node(old) = heap.node(1, Vec::new()) else {
        panic!("`Heap::node` returns a node");
    };
    heap.release(Ref::Node(old)).unwrap();
    // The new node takes the freed slot, with the next generation.
    let new = heap.node(2, Vec::new());
    assert_ne!(new, Ref::Node(old));
    assert_eq!(heap.nodes.len(), 1);

    let stale = Error::StaleHandle(old);
    assert_eq!(heap.nodes.get(old).err(), Some(stale.clone()));
    assert_eq!(heap.nodes.get_mut(old).err(), Some(stale.clone()));
    assert_eq!(heap.nodes.count(old), Err(stale.clone()));
    assert_eq!(heap.nodes.increment(old), Err(stale.clone()));
    assert_eq!(heap.nodes.decrement(old), Err(stale.clone()));
    assert_eq!(heap.release(Ref::Node(old)), Err(stale));
    assert_eq!(heap.count(new), Ok(1));
}

#[test]
fn a_handle_past_the_end_of_an_arena_is_stale() {
    let mut heap = Heap::default();
    let mut other = Heap::default();
    other.leaf(1);
    let Ref::Leaf(second) = other.leaf(2) else {
        panic!("`Heap::leaf` returns a leaf");
    };
    heap.leaf(3);
    assert_eq!(
        heap.leaves.get(second).err(),
        Some(Error::StaleHandle(second))
    );
}

#[test]
fn a_dying_object_is_stale_until_it_is_freed() {
    let mut heap = Heap::default();
    let Ref::Leaf(leaf) = heap.leaf(1) else {
        panic!("`Heap::leaf` returns a leaf");
    };
    heap.leaves.decrement(leaf).unwrap();

    let stale = Error::StaleHandle(leaf);
    assert_eq!(heap.leaves.get(leaf).err(), Some(stale.clone()));
    assert_eq!(heap.leaves.get_mut(leaf).err(), Some(stale.clone()));
    assert_eq!(heap.leaves.count(leaf), Err(stale.clone()));
    assert_eq!(heap.leaves.increment(leaf), Err(stale.clone()));
    assert_eq!(heap.leaves.decrement(leaf), Err(stale));
    // It still holds its slot and its charge.
    assert_eq!((heap.leaves.len(), heap.meter.bytes()), (1, 24));

    assert_eq!(heap.free_dying(), Ok(true));
    assert_eq!(heap.free_dying(), Ok(false));
    assert_eq!((heap.leaves.len(), heap.meter.bytes()), (0, 0));
    assert_eq!(heap.freed, [1]);
}

#[test]
fn an_object_with_more_references_survives_a_release() {
    let mut heap = Heap::default();
    let leaf = heap.leaf(1);
    heap.increment(leaf).unwrap();
    assert_eq!(heap.count(leaf), Ok(2));
    heap.release(leaf).unwrap();
    assert_eq!(heap.count(leaf), Ok(1));
    assert!(heap.freed.is_empty());
}

#[test]
fn releasing_frees_everything_only_the_object_kept_alive() {
    let mut heap = Heap::default();
    let shared = heap.leaf(1);
    let only = heap.leaf(2);
    let kept = heap.leaf(3);
    heap.increment(shared).unwrap();
    heap.increment(kept).unwrap();
    let inner = heap.node(4, vec![only, shared]);
    let root = heap.node(5, vec![inner, shared, kept]);

    heap.release(root).unwrap();
    // The root first, then the node it held, then the leaves that died, the last to die first.
    assert_eq!(heap.freed, [5, 4, 1, 2]);
    assert_eq!(heap.count(kept), Ok(1));
    assert_eq!(heap.len(), 1);
    assert_eq!(heap.meter.bytes(), 24);
}

#[test]
fn a_reference_counted_once_too_few_times_gives_the_internal_error() {
    let mut heap = Heap::default();
    let leaf = heap.leaf(1);
    // Two nodes hold the leaf, but its count says one: a counting bug.
    let first = heap.node(2, vec![leaf]);
    let second = heap.node(3, vec![leaf]);
    heap.release(first).unwrap();
    let Ref::Leaf(handle) = leaf else {
        panic!("`Heap::leaf` returns a leaf");
    };
    assert_eq!(heap.release(second), Err(Error::StaleHandle(handle)));
    assert_eq!(heap.freed, [2, 1, 3]);
}

#[test]
fn a_fixed_sequence_of_allocations_counts_exactly_its_charges() {
    let mut heap = Heap::default();
    let mut counts = Vec::new();
    let leaves: Vec<Ref> = (0..5).map(|name| heap.leaf(name)).collect();
    counts.push(heap.meter.bytes());
    let node = heap.node(5, leaves[..2].to_vec());
    counts.push(heap.meter.bytes());
    heap.release(leaves[4]).unwrap();
    counts.push(heap.meter.bytes());
    heap.leaf(6);
    counts.push(heap.meter.bytes());
    heap.release(node).unwrap();
    counts.push(heap.meter.bytes());
    // Five leaves (the fifth grows the arena past 4 slots), a node, a leaf freed, a leaf that
    // reuses its slot, and the node freed with its two leaves.
    assert_eq!(counts, [120, 168, 144, 168, 72]);
}

/// A link of a chain, which holds the reference to the link after it.
#[derive(Debug)]
struct Link {
    next: Option<Handle>,
}

impl Object for Link {
    const CHARGE: u64 = 32;
}

/// A heap of chain links.
#[derive(Debug, Default)]
struct Chain {
    links: Arena<Link>,
    meter: Meter,
}

impl Arenas for Chain {
    type Ref = Handle;

    fn decrement(&mut self, reference: Handle) -> Result<(), Error> {
        self.links.decrement(reference)
    }

    fn free_dying(&mut self) -> Result<bool, Error> {
        let Some(link) = self.links.take_dying(&mut self.meter) else {
            return Ok(false);
        };
        link.next.map_or(Ok(()), |next| self.decrement(next))?;
        Ok(true)
    }
}

/// The length of the chains that the stack tests build.
const CHAIN_LENGTH: u32 = 10_000_000;

/// The stack of the thread that runs each stack test: far too small for a recursion
/// `CHAIN_LENGTH` deep.
const SMALL_STACK: usize = 256 * 1024;

/// Builds a chain of `CHAIN_LENGTH` links, and returns it with the reference to its head.
fn build_chain() -> (Chain, Handle) {
    let mut chain = Chain::default();
    let mut head = None;
    for _ in 0..CHAIN_LENGTH {
        let link = Link { next: head };
        head = Some(
            chain
                .links
                .insert(link, &mut chain.meter)
                .expect("the machine has room"),
        );
    }
    (chain, head.expect("the chain has links"))
}

/// Runs `test` on a thread with `SMALL_STACK` bytes of stack, and returns its result.
fn on_a_small_stack<T: Send + 'static>(test: impl FnOnce() -> T + Send + 'static) -> T {
    thread::Builder::new()
        .stack_size(SMALL_STACK)
        .spawn(test)
        .expect("the thread starts")
        .join()
        .expect("the test thread doesn't panic")
}

#[test]
fn releasing_a_chain_of_ten_million_links_does_not_overflow_the_stack() {
    let (links, bytes) = on_a_small_stack(|| {
        let (mut chain, head) = build_chain();
        chain
            .release(head)
            .map(|()| (chain.links.len(), chain.meter.bytes()))
    })
    .unwrap();
    assert_eq!((links, bytes), (0, 0));
}

#[test]
fn dropping_an_arena_of_ten_million_links_does_not_overflow_the_stack() {
    let held = on_a_small_stack(|| {
        let (chain, _) = build_chain();
        let held = chain.links.len();
        drop(chain);
        held
    });
    assert_eq!(held, 10_000_000);
}

/// An object that counts how many objects of its kind were dropped, and may hold a reference to
/// another.
#[derive(Debug)]
struct Tracked {
    next: Option<Handle>,
    drops: Rc<Cell<u32>>,
}

impl Drop for Tracked {
    fn drop(&mut self) {
        self.drops.set(self.drops.get() + 1);
    }
}

impl Object for Tracked {
    const CHARGE: u64 = 40;
}

#[test]
fn dropping_an_arena_drops_every_object_it_holds() {
    let drops = Rc::new(Cell::new(0));
    let mut meter = Meter::new();
    let mut arena = Arena::new();
    let mut insert = |arena: &mut Arena<Tracked>, next| {
        let object = Tracked {
            next,
            drops: Rc::clone(&drops),
        };
        arena.insert(object, &mut meter).unwrap()
    };
    // A loop that no count frees: each refers to the other.
    let first = insert(&mut arena, None);
    let second = insert(&mut arena, Some(first));
    arena.increment(second).unwrap();
    arena.get_mut(first).unwrap().next = Some(second);
    // A live object, and a dying one.
    insert(&mut arena, None);
    let dying = insert(&mut arena, None);
    arena.decrement(dying).unwrap();
    // A freed one, whose slot is free.
    let freed = insert(&mut arena, None);
    arena.decrement(freed).unwrap();
    drop(arena.take_dying(&mut meter));
    assert_eq!(drops.get(), 1);

    assert_eq!(arena.len(), 4);
    drop(arena);
    assert_eq!(drops.get(), 5);
}

/// One step of the model test, with its indexes taken modulo the number of references held when
/// it runs.
#[derive(Clone, Debug)]
enum Step {
    /// Insert a leaf.
    Leaf,
    /// Insert a node that takes over the held references at these indexes.
    Node(Vec<u64>),
    /// Copy the held reference at this index, adding to its count.
    Share(u64),
    /// Release the held reference at this index.
    Release(u64),
}

/// Generates up to a few dozen steps, fewer and simpler as the choices shrink toward 0.
fn steps(source: &mut Source) -> Vec<Step> {
    let mut steps = Vec::new();
    while source.below(16) != 0 {
        steps.push(match source.below(4) {
            0 => Step::Leaf,
            1 => {
                let mut taken = Vec::new();
                while source.below(3) != 0 {
                    taken.push(source.below(64));
                }
                Step::Node(taken)
            }
            2 => Step::Share(source.below(64)),
            _ => Step::Release(source.below(64)),
        });
    }
    steps
}

/// What the model knows of an object: the reference to it, its count while it lives, and the
/// objects it refers to, by their positions in the model.
struct Modeled {
    reference: Ref,
    count: u32,
    refs: Vec<usize>,
}

/// Takes one from the model's count of object `index`, and from each object a freed one held.
fn model_release(objects: &mut [Modeled], index: usize) {
    let mut work = vec![index];
    while let Some(index) = work.pop() {
        let object = &mut objects[index];
        object.count -= 1;
        if object.count == 0 {
            work.extend(object.refs.iter().copied());
        }
    }
}

/// Checks that the heap agrees with the model: each live object's count, each freed object's
/// stale handle, and the bytes of the live objects.
fn agrees(heap: &Heap, objects: &[Modeled]) -> Result<(), String> {
    let mut bytes = 0;
    for object in objects {
        let expected = match (object.count, object.reference) {
            (0, Ref::Node(handle) | Ref::Leaf(handle)) => Err(Error::StaleHandle(handle)),
            (count, Ref::Node(_)) => {
                bytes += Node::CHARGE;
                Ok(count)
            }
            (count, Ref::Leaf(_)) => {
                bytes += Leaf::CHARGE;
                Ok(count)
            }
        };
        let actual = heap.count(object.reference);
        if actual != expected {
            return Err(format!(
                "{:?}: {actual:?}, not {expected:?}",
                object.reference
            ));
        }
    }
    if heap.meter.bytes() == bytes {
        Ok(())
    } else {
        Err(format!("{} bytes, not {bytes}", heap.meter.bytes()))
    }
}

/// Runs `steps` on a heap and on the model, checking after each step that they agree, then
/// releases every reference still held and checks that the heap is empty.
fn run_against_the_model(steps: &[Step]) -> Result<(), String> {
    let mut heap = Heap::default();
    let mut objects: Vec<Modeled> = Vec::new();
    let mut held: Vec<usize> = Vec::new();
    for step in steps {
        let pick = |held: &[usize], at: u64| usize::try_from(at).map(|at| at % held.len());
        match step {
            Step::Node(_) | Step::Share(_) | Step::Release(_) if held.is_empty() => {}
            Step::Leaf => {
                let name = u32::try_from(objects.len()).map_err(|error| error.to_string())?;
                let reference = heap.leaf(name);
                held.push(objects.len());
                objects.push(Modeled {
                    reference,
                    count: 1,
                    refs: Vec::new(),
                });
            }
            Step::Node(taken) => {
                let mut refs = Vec::new();
                for &at in taken {
                    if held.is_empty() {
                        break;
                    }
                    let position = pick(&held, at).map_err(|error| error.to_string())?;
                    refs.push(held.swap_remove(position));
                }
                let name = u32::try_from(objects.len()).map_err(|error| error.to_string())?;
                let reference =
                    heap.node(name, refs.iter().map(|&i| objects[i].reference).collect());
                held.push(objects.len());
                objects.push(Modeled {
                    reference,
                    count: 1,
                    refs,
                });
            }
            Step::Share(at) => {
                let index = held[pick(&held, *at).map_err(|error| error.to_string())?];
                heap.increment(objects[index].reference)
                    .map_err(|error| error.to_string())?;
                objects[index].count += 1;
                held.push(index);
            }
            Step::Release(at) => {
                let index = held.swap_remove(pick(&held, *at).map_err(|error| error.to_string())?);
                heap.release(objects[index].reference)
                    .map_err(|error| error.to_string())?;
                model_release(&mut objects, index);
            }
        }
        agrees(&heap, &objects)?;
    }
    for index in held {
        heap.release(objects[index].reference)
            .map_err(|error| error.to_string())?;
        model_release(&mut objects, index);
    }
    agrees(&heap, &objects)?;
    if heap.len() == 0 && heap.freed.len() == objects.len() {
        Ok(())
    } else {
        Err(format!(
            "{} objects left, {} freed",
            heap.len(),
            heap.freed.len()
        ))
    }
}

#[test]
fn counts_and_frees_match_a_model_of_reference_counting() {
    Config::default().assert(steps, |steps| run_against_the_model(steps));
}
