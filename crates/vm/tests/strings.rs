//! Tests of values and strings through the crate's public API: interning, the hash seed, string
//! comparison, counting references to strings, and the bytes strings count.

use lunaferra_testkit::{Config, Source};
use lunaferra_vm::{Arenas, Error, Handle, Heap, Value};

/// The bytes a string's object counts, its slot included.
const OBJECT: u64 = 48;
/// The bytes an interned string's entry in the intern table counts.
const ENTRY: u64 = 32;

/// Makes a string with `bytes` in `heap`, and returns its handle.
fn string(heap: &mut Heap, bytes: &[u8]) -> Handle {
    match heap.create_string(bytes) {
        Ok(Value::String(handle)) => handle,
        other => panic!("`create_string` returned {other:?}"),
    }
}

/// A string of 41 bytes, one too long to be interned.
const LONG: &[u8; 41] = b"a string of forty-one bytes, not interned";

#[test]
fn two_short_strings_with_the_same_bytes_share_one_handle() {
    let mut heap = Heap::with_seed(1);
    let first = string(&mut heap, b"hello");
    let second = string(&mut heap, b"hello");
    assert_eq!(first, second);
    assert_eq!(heap.bytes(), OBJECT + 5 + ENTRY);

    // The string has two references: the first release leaves it, and the second frees it.
    heap.release(Value::String(first)).unwrap();
    assert_eq!(heap.string_bytes(first), Ok(&b"hello"[..]));
    heap.release(Value::String(second)).unwrap();
    assert_eq!(heap.string_bytes(first), Err(Error::StaleHandle(first)));
    assert_eq!(heap.bytes(), 0);
}

#[test]
fn short_strings_with_different_bytes_are_different_strings() {
    let mut heap = Heap::with_seed(1);
    let handles = [b"a", b"b", b"A"].map(|bytes| string(&mut heap, bytes));
    assert_ne!(handles[0], handles[1]);
    assert_ne!(handles[0], handles[2]);
    assert_ne!(handles[1], handles[2]);
    assert_eq!(heap.bytes(), 3 * (OBJECT + 1 + ENTRY));
}

#[test]
fn the_empty_string_is_interned() {
    let mut heap = Heap::with_seed(1);
    let first = string(&mut heap, b"");
    assert_eq!(string(&mut heap, b""), first);
    assert_eq!(heap.string_bytes(first), Ok(&b""[..]));
    assert_eq!(heap.bytes(), OBJECT + ENTRY);
}

#[test]
fn a_string_of_40_bytes_is_interned_and_one_of_41_is_not() {
    let mut heap = Heap::with_seed(1);
    let forty = [b'x'; 40];
    assert_eq!(string(&mut heap, &forty), string(&mut heap, &forty));
    let first = string(&mut heap, LONG);
    let second = string(&mut heap, LONG);
    assert_ne!(first, second);
    assert_eq!(heap.string_bytes(second), Ok(&LONG[..]));
    assert_eq!(heap.bytes(), (OBJECT + 40 + ENTRY) + 2 * (OBJECT + 41));
}

#[test]
fn a_string_holds_any_bytes() {
    let mut heap = Heap::with_seed(1);
    let bytes = [0, 0xff, b'\n', 0xc3, 0x28];
    let handle = string(&mut heap, &bytes);
    assert_eq!(heap.string_bytes(handle), Ok(&bytes[..]));
}

#[test]
fn a_string_interned_again_after_it_is_freed_is_a_new_string() {
    let mut heap = Heap::with_seed(1);
    let old = string(&mut heap, b"again");
    heap.release(Value::String(old)).unwrap();
    let new = string(&mut heap, b"again");
    assert_ne!(new, old);
    assert_eq!(heap.string_bytes(old), Err(Error::StaleHandle(old)));
    assert_eq!(heap.string_bytes(new), Ok(&b"again"[..]));
}

#[test]
fn a_short_string_leaves_the_intern_table_when_its_last_reference_goes() {
    let mut heap = Heap::with_seed(1);
    let old = string(&mut heap, b"x");
    // The string is dying but not yet freed: its entry is gone, and its object still counts.
    heap.decrement(Value::String(old)).unwrap();
    assert_eq!(heap.bytes(), OBJECT + 1);

    let new = string(&mut heap, b"x");
    assert_ne!(new, old);
    assert_eq!(heap.bytes(), (OBJECT + 1) + (OBJECT + 1 + ENTRY));
    assert_eq!(heap.free_dying(), Ok(true));
    assert_eq!(heap.free_dying(), Ok(false));
    assert_eq!(heap.bytes(), OBJECT + 1 + ENTRY);
    assert_eq!(heap.string_bytes(new), Ok(&b"x"[..]));
    assert_eq!(string(&mut heap, b"x"), new);
}

#[test]
fn many_strings_stay_interned_while_others_come_and_go() {
    let mut heap = Heap::with_seed(9);
    let names: Vec<Vec<u8>> = (0..1000).map(|n| format!("s{n}").into_bytes()).collect();
    let first: Vec<Handle> = names.iter().map(|name| string(&mut heap, name)).collect();
    for handle in first.iter().skip(1).step_by(2) {
        heap.release(Value::String(*handle)).unwrap();
    }
    // The strings still held are found again; the others are made again.
    for (index, name) in names.iter().enumerate() {
        let again = string(&mut heap, name);
        assert_eq!(again == first[index], index % 2 == 0, "string {index}");
        assert_eq!(heap.string_bytes(again), Ok(&name[..]));
    }
    let charges: u64 = names
        .iter()
        .map(|name| OBJECT + u64::try_from(name.len()).unwrap() + ENTRY)
        .sum();
    assert_eq!(heap.bytes(), charges);
}

#[test]
fn two_states_get_different_seeds() {
    assert_ne!(Heap::new().seed(), Heap::new().seed());
    assert_ne!(Heap::default().seed(), Heap::default().seed());
}

#[test]
fn a_state_keeps_the_seed_it_is_given() {
    for seed in [0, 1, u64::MAX] {
        assert_eq!(Heap::with_seed(seed).seed(), seed);
    }
}

/// Builds a list of strings of up to 100 bytes, so that some are short and some long.
fn strings(source: &mut Source) -> Vec<Vec<u8>> {
    let mut strings = Vec::new();
    while source.below(8) != 0 {
        let length = source.below(101);
        let bytes = (0..length)
            .map(|_| u8::try_from(source.below(256)).expect("a choice below 256 fits a byte"))
            .collect();
        strings.push(bytes);
    }
    strings
}

/// Makes each string in a heap with `seed`, in the order given, and returns their hashes, in the
/// order of `strings`.
fn hashes(seed: u64, strings: &[Vec<u8>], reversed: bool) -> Vec<u64> {
    let mut heap = Heap::with_seed(seed);
    let order: Vec<usize> = if reversed {
        (0..strings.len()).rev().collect()
    } else {
        (0..strings.len()).collect()
    };
    let mut hashes = vec![0; strings.len()];
    for index in order {
        let handle = string(&mut heap, &strings[index]);
        hashes[index] = heap.string_hash(handle).expect("the string is live");
    }
    hashes
}

#[test]
fn two_states_given_the_same_seed_hash_every_string_alike() {
    let generate = |source: &mut Source| (source.below(u64::MAX), strings(source));
    Config::default().assert(generate, |(seed, strings)| {
        hashes(*seed, strings, false) == hashes(*seed, strings, true)
    });
}

#[test]
fn string_hashes_under_a_fixed_seed_never_change() {
    // `pairs` visits a table's keys in an order these hashes fix, so a change to them changes
    // that order for every host that fixes its seed. Each value is SipHash-1-3 under the key that
    // SplitMix64 expands from the seed.
    let forty = [b'z'; 40];
    let fifty = b"0123456789".repeat(5);
    let inputs: [&[u8]; 5] = [b"", b"a", b"key", &forty, &fifty];
    let expected: [(u64, [u64; 5]); 3] = [
        (
            0,
            [
                0x4126_a35f_4783_e576,
                0x47bb_627b_6ecf_c12c,
                0x633b_218f_40e9_0c28,
                0x7599_21ff_a23e_3804,
                0x3a31_34bf_bf4b_36dd,
            ],
        ),
        (
            1,
            [
                0x3d88_4f5d_218d_ae00,
                0x48ab_d70a_58ba_4e72,
                0x0788_3b77_27d4_2e08,
                0x53d6_b229_6f98_ce41,
                0x2b47_6021_a41c_b10e,
            ],
        ),
        (
            2,
            [
                0xc61c_debb_07bc_08d3,
                0x4c2e_3d72_9f14_237f,
                0xc3b8_27d9_0277_464d,
                0xf52e_fa22_4db1_d7e4,
                0x4fdc_530d_b587_fcaa,
            ],
        ),
    ];
    for (seed, hashes) in expected {
        let mut heap = Heap::with_seed(seed);
        let actual = inputs.map(|bytes| {
            let handle = string(&mut heap, bytes);
            heap.string_hash(handle).unwrap()
        });
        assert_eq!(actual, hashes, "seed {seed}");
    }
}

#[test]
fn a_long_strings_hash_is_kept_after_its_first_use() {
    let mut heap = Heap::with_seed(3);
    let handle = string(&mut heap, LONG);
    let first = heap.string_hash(handle).unwrap();
    assert_eq!(heap.string_hash(handle), Ok(first));
    let mut other = Heap::with_seed(3);
    let same = string(&mut other, LONG);
    assert_eq!(other.string_hash(same), Ok(first));
    // Hashing counts no bytes.
    assert_eq!(heap.bytes(), OBJECT + 41);
}

#[test]
fn strings_compare_by_their_bytes() {
    let mut heap = Heap::with_seed(1);
    let short = string(&mut heap, b"short");
    let other_short = string(&mut heap, b"other");
    let long = string(&mut heap, LONG);
    let same_long = string(&mut heap, LONG);
    let mut different = *LONG;
    different[40] = b'?';
    let different_long = string(&mut heap, &different);

    assert_eq!(heap.strings_equal(short, short), Ok(true));
    assert_eq!(heap.strings_equal(short, other_short), Ok(false));
    assert_eq!(heap.strings_equal(long, same_long), Ok(true));
    assert_eq!(heap.strings_equal(long, different_long), Ok(false));
    assert_eq!(heap.strings_equal(long, short), Ok(false));
    assert_eq!(heap.strings_equal(short, long), Ok(false));
}

#[test]
fn a_stale_string_handle_returns_the_internal_error() {
    let mut heap = Heap::with_seed(1);
    let live = string(&mut heap, b"live");
    for bytes in [&b"gone"[..], &LONG[..]] {
        let stale = string(&mut heap, bytes);
        heap.release(Value::String(stale)).unwrap();
        let error = Error::StaleHandle(stale);
        assert_eq!(heap.string_bytes(stale), Err(error.clone()));
        assert_eq!(heap.string_hash(stale), Err(error.clone()));
        assert_eq!(heap.strings_equal(stale, live), Err(error.clone()));
        assert_eq!(heap.strings_equal(live, stale), Err(error.clone()));
        assert_eq!(heap.increment(Value::String(stale)), Err(error.clone()));
        assert_eq!(heap.decrement(Value::String(stale)), Err(error.clone()));
        assert_eq!(heap.release(Value::String(stale)), Err(error));
    }
    assert_eq!(heap.string_bytes(live), Ok(&b"live"[..]));
}

#[test]
fn numbers_booleans_and_nil_hold_no_reference() {
    let mut heap = Heap::with_seed(1);
    let values = [
        Value::Nil,
        Value::Boolean(true),
        Value::Integer(-3),
        Value::Float(0.5),
    ];
    for value in values {
        assert_eq!(heap.increment(value), Ok(()));
        assert_eq!(heap.decrement(value), Ok(()));
        assert_eq!(heap.release(value), Ok(()));
    }
    assert_eq!(heap.free_dying(), Ok(false));
    assert_eq!(heap.bytes(), 0);
}

#[test]
fn a_copied_string_needs_a_release_for_each_reference() {
    let mut heap = Heap::with_seed(1);
    let value = heap.create_string(LONG).unwrap();
    heap.increment(value).unwrap();
    heap.release(value).unwrap();
    assert_eq!(heap.bytes(), OBJECT + 41);
    heap.release(value).unwrap();
    assert_eq!(heap.bytes(), 0);
}

#[test]
fn a_fixed_sequence_of_strings_counts_exactly_its_charges() {
    let mut heap = Heap::with_seed(1);
    let mut counts = Vec::new();
    let short = heap.create_string(b"abc").unwrap();
    counts.push(heap.bytes());
    heap.create_string(b"abc").unwrap();
    counts.push(heap.bytes());
    let long = heap.create_string(LONG).unwrap();
    counts.push(heap.bytes());
    heap.release(long).unwrap();
    counts.push(heap.bytes());
    heap.release(short).unwrap();
    counts.push(heap.bytes());
    heap.release(short).unwrap();
    counts.push(heap.bytes());
    // A short string (48 + 3 + 32), the same one again, a long one (48 + 41), the long one
    // freed, one of the short one's two references dropped, and the short one freed.
    assert_eq!(counts, [83, 83, 172, 83, 83, 0]);
}

/// One step of a generated sequence of operations on a heap's strings.
#[derive(Clone, Debug)]
enum Step {
    /// Make a string with these bytes, and hold the reference.
    Create(Vec<u8>),
    /// Copy the held reference at this position, modulo the number held.
    Copy(u64),
    /// Release the held reference at this position, modulo the number held.
    Release(u64),
}

/// Builds a sequence of steps whose strings often repeat: short strings of up to 3 bytes, and long
/// strings of 41 to 43 copies of one byte, each over the bytes `a` and `b`.
fn steps(source: &mut Source) -> Vec<Step> {
    let mut steps = Vec::new();
    while source.below(16) != 0 {
        let step = match source.below(3) {
            0 => {
                let byte = |source: &mut Source| {
                    b'a' + u8::try_from(source.below(2)).expect("a choice below 2 fits a byte")
                };
                let bytes = if source.below(2) == 0 {
                    let length = source.below(4);
                    (0..length).map(|_| byte(source)).collect()
                } else {
                    let length = usize::try_from(41 + source.below(3))
                        .expect("a length below 44 fits a usize");
                    vec![byte(source); length]
                };
                Step::Create(bytes)
            }
            1 => Step::Copy(source.below(64)),
            _ => Step::Release(source.below(64)),
        };
        steps.push(step);
    }
    steps
}

/// Returns the bytes `held`'s distinct strings count, from the charges of the memory spec.
fn charges(held: &[(Handle, Vec<u8>)]) -> u64 {
    let mut seen: Vec<Handle> = Vec::new();
    let mut total = 0;
    for (handle, bytes) in held {
        if !seen.contains(handle) {
            seen.push(*handle);
            let interned = if bytes.len() <= 40 { ENTRY } else { 0 };
            total += OBJECT + u64::try_from(bytes.len()).expect("a length fits a u64") + interned;
        }
    }
    total
}

/// Runs `steps` on a heap, and checks after each one that every held string has its bytes, that
/// held short strings with the same bytes share one handle, and that the heap counts the charges
/// of the strings held. At the end it releases everything, and expects no bytes left.
fn run_against_the_model(steps: &[Step]) -> Result<(), String> {
    let mut heap = Heap::with_seed(5);
    let mut held: Vec<(Handle, Vec<u8>)> = Vec::new();
    for step in steps {
        match step {
            Step::Create(bytes) => held.push((string(&mut heap, bytes), bytes.clone())),
            Step::Copy(_) | Step::Release(_) if held.is_empty() => {}
            Step::Copy(position) => {
                let index = usize::try_from(*position).expect("a choice below 64 fits a usize")
                    % held.len();
                heap.increment(Value::String(held[index].0))
                    .expect("a held string is live");
                held.push(held[index].clone());
            }
            Step::Release(position) => {
                let index = usize::try_from(*position).expect("a choice below 64 fits a usize")
                    % held.len();
                let (handle, _) = held.swap_remove(index);
                heap.release(Value::String(handle))
                    .expect("a held string is live");
            }
        }
        for (handle, bytes) in &held {
            if heap.string_bytes(*handle) != Ok(&bytes[..]) {
                return Err(format!("{handle:?} lost its bytes {bytes:?}"));
            }
            let twins = held
                .iter()
                .filter(|(other, other_bytes)| other_bytes == bytes && other != handle);
            for (other, _) in twins {
                if bytes.len() <= 40 {
                    return Err(format!("{bytes:?} is in {handle:?} and {other:?}"));
                }
                if heap.strings_equal(*handle, *other) != Ok(true) {
                    return Err(format!("{handle:?} and {other:?} differ"));
                }
            }
        }
        if heap.bytes() != charges(&held) {
            return Err(format!(
                "the heap counts {} bytes, and the model {}",
                heap.bytes(),
                charges(&held)
            ));
        }
    }
    for (handle, _) in held {
        heap.release(Value::String(handle))
            .expect("a held string is live");
    }
    if heap.bytes() == 0 {
        Ok(())
    } else {
        Err(format!("{} bytes left after every release", heap.bytes()))
    }
}

#[test]
fn strings_match_a_model_of_interning_and_counting() {
    Config::default().assert(steps, |steps| run_against_the_model(steps));
}

/// Returns `count` short strings whose hashes under `seed` have the low 3 bits 0, so that they
/// share a home bucket in an intern table of 4 or of 8 buckets.
fn colliding(seed: u64, count: usize) -> Vec<Vec<u8>> {
    let mut heap = Heap::with_seed(seed);
    let mut chosen = Vec::new();
    for index in 0.. {
        let bytes = format!("collide {index}").into_bytes();
        let handle = string(&mut heap, &bytes);
        if heap.string_hash(handle).expect("a hash") & 7 == 0 {
            chosen.push(bytes);
        }
        if chosen.len() == count {
            break;
        }
    }
    chosen
}

#[test]
fn interning_counts_each_probe_step_past_the_first_for_strings_crafted_to_collide() {
    let seed = 5;
    let names = colliding(seed, 4);
    let mut heap = Heap::with_seed(seed);
    let mut units = Vec::new();
    for name in &names {
        let before = heap.work_units();
        string(&mut heap, name);
        units.push(heap.work_units() - before);
    }
    // The second string's lookup passes the first and stops at the empty bucket after it, then
    // takes that bucket: 1 and 1. The third passes two, twice. The fourth passes three, then the
    // table grows to 8 buckets and puts the first three back, passing 0, 1, and 2, and the fourth
    // passes three again.
    assert_eq!(units, [0, 2, 4, 9]);
    // Interning a string again finds it after the strings before it in the walk.
    for (name, passed) in names.iter().zip([0, 1, 2, 3]) {
        let before = heap.work_units();
        string(&mut heap, name);
        assert_eq!(heap.work_units() - before, passed);
    }
}

#[test]
fn a_string_leaving_the_intern_table_counts_the_buckets_it_examines() {
    let seed = 5;
    let names = colliding(seed, 3);
    let mut heap = Heap::with_seed(seed);
    let handles: Vec<Handle> = names.iter().map(|name| string(&mut heap, name)).collect();
    let before = heap.work_units();
    // The first string is at its home bucket. The two after it move back one bucket each, and
    // the walk ends at the empty bucket after them: three buckets past the first.
    heap.release(Value::String(handles[0])).expect("a release");
    assert_eq!(heap.work_units() - before, 3);
}
