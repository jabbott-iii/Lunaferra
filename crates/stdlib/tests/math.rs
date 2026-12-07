//! Tests of the math library that its conformance script can't make: the cases where Lunaferra
//! differs from PUC-Rio Lua 5.5.1 on purpose, such as arguments that convert nothing (ADR-0023) and
//! floats that don't stand in for integers (ADR-0024); the first seed of `math.random`, and the one
//! `math.randomseed()` takes, which come from the state's seed (ADR-0064); and the work units
//! `math.min` and `math.max` count under the limits a host sets. Each runs Lunaferra source in a
//! state with the base and math libraries, through `Vm::load_text`.

use std::cell::RefCell;
use std::rc::Rc;

use lunaferra_stdlib::{open_base, open_math};
use lunaferra_testkit::Xoshiro256StarStar;
use lunaferra_vm::{Arenas, Error, Limits, Value, Vm};

/// A state with the base and math libraries, and what it printed.
struct State {
    vm: Vm,
    output: Rc<RefCell<Vec<u8>>>,
}

impl State {
    /// Returns a state with `seed` and the base and math libraries, whose output it keeps.
    fn with_seed(seed: u64) -> Self {
        let mut vm = Vm::with_seed(seed).expect("a state");
        open_base(&mut vm).expect("the base library opens");
        open_math(&mut vm).expect("the math library opens");
        let output: Rc<RefCell<Vec<u8>>> = Rc::default();
        let sink = Rc::clone(&output);
        vm.set_output_sink(move |text| sink.borrow_mut().extend_from_slice(text));
        Self { vm, output }
    }

    /// Returns a state with seed 0.
    fn new() -> Self {
        Self::with_seed(0)
    }

    /// Compiles `source`, and returns the function, which the caller releases.
    fn load(&mut self, source: &str) -> Value {
        self.vm
            .load_text(source.as_bytes(), b"=test", None)
            .expect("the source compiles")
    }

    /// Runs `source`, and returns what it printed, or the text of its error.
    fn run(&mut self, source: &str) -> Result<String, String> {
        self.output.borrow_mut().clear();
        let chunk = self.load(source);
        let results = self.vm.call(chunk, &[]);
        self.vm.heap_mut().release(chunk).expect("a release");
        match results {
            Ok(values) => {
                self.release(&values);
                Ok(String::from_utf8_lossy(&self.output.borrow()).into_owned())
            }
            Err(error) => {
                let text = String::from_utf8_lossy(&self.vm.heap().error_text(&error)).into_owned();
                if let Error::Value(value) = error {
                    self.vm.heap_mut().release(value).expect("a release");
                }
                Err(text)
            }
        }
    }

    /// Runs `source`, and returns its results, which are integers.
    fn integers(&mut self, source: &str) -> Vec<i64> {
        let chunk = self.load(source);
        let results = self.vm.call(chunk, &[]).expect("the chunk runs");
        self.vm.heap_mut().release(chunk).expect("a release");
        results
            .into_iter()
            .map(|value| match value {
                Value::Integer(n) => n,
                other => panic!("{other:?} is no integer"),
            })
            .collect()
    }

    /// Releases each of `values`.
    fn release(&mut self, values: &[Value]) {
        for &value in values {
            self.vm.heap_mut().release(value).expect("a release");
        }
    }
}

/// Returns PUC-Rio's generator seeded with `n1` and `n2`, as its `setseed` seeds one.
fn seeded(n1: u64, n2: u64) -> Xoshiro256StarStar {
    let mut generator = Xoshiro256StarStar::from_state([n1, 0xff, n2, 0]).expect("a state");
    for _ in 0..16 {
        generator.next_u64();
    }
    generator
}

/// Returns the seeds that [`lunaferra_vm::Heap::make_seed`] makes first and second for a state
/// with `seed`.
fn first_seeds(seed: u64) -> (u64, u64) {
    let mut vm = Vm::with_seed(seed).expect("a state");
    let heap = vm.heap_mut();
    (heap.make_seed(), heap.make_seed())
}

/// Returns the least instruction limit at which `math.<name>` runs with `arguments`, 0 when it
/// counts no work, which is what it counts, since a call from the host counts none of its own.
fn units(name: &str, arguments: &str) -> u64 {
    let runs_within = |limit: u64| {
        let mut state = State::new();
        let chunk = state.load(&format!("return math.{name}, {arguments}"));
        let values = state.vm.call(chunk, &[]).expect("the chunk runs");
        state.vm.heap_mut().release(chunk).expect("a release");
        state
            .vm
            .heap_mut()
            .set_limits(Limits::default().instructions(limit));
        let result = state.vm.call(values[0], &values[1..]);
        state.vm.heap_mut().set_limits(Limits::default());
        state.release(&values);
        match result {
            Ok(results) => {
                state.release(&results);
                true
            }
            Err(error) => {
                assert_eq!(
                    error,
                    Error::InstructionLimit { limit },
                    "{name}({arguments})"
                );
                false
            }
        }
    };
    if runs_within(0) {
        return 0;
    }
    let (mut low, mut high) = (0, 1 << 20);
    assert!(
        runs_within(high),
        "{name}({arguments}) runs within 2^20 units"
    );
    while high - low > 1 {
        let middle = low + (high - low) / 2;
        if runs_within(middle) {
            high = middle;
        } else {
            low = middle;
        }
    }
    high
}

#[test]
fn no_math_function_converts_a_numeric_string() {
    // PUC-Rio converts each of these arguments; Lunaferra converts none (ADR-0023).
    let cases = [
        ("abs", "'1'", 1),
        ("acos", "'1'", 1),
        ("asin", "'1'", 1),
        ("atan", "'1'", 1),
        ("atan", "1, '1'", 2),
        ("ceil", "'1'", 1),
        ("cos", "'1'", 1),
        ("deg", "'1'", 1),
        ("exp", "'1'", 1),
        ("floor", "'1'", 1),
        ("fmod", "'1', 1", 1),
        ("fmod", "1, '1'", 2),
        ("frexp", "'1'", 1),
        ("ult", "'1', 1", 1),
        ("ult", "1, '1'", 2),
        ("ldexp", "'1', 1", 1),
        ("ldexp", "1, '1'", 2),
        ("log", "'1'", 1),
        ("log", "1, '2'", 2),
        ("modf", "'1'", 1),
        ("rad", "'1'", 1),
        ("sin", "'1'", 1),
        ("sqrt", "'1'", 1),
        ("tan", "'1'", 1),
        ("random", "'2'", 1),
        ("random", "'1', 2", 1),
        ("random", "1, '2'", 2),
        ("randomseed", "'1'", 1),
        ("randomseed", "1, '1'", 2),
    ];
    let mut state = State::new();
    for (name, arguments, n) in cases {
        let source = format!("print(pcall(math.{name}, {arguments}))");
        assert_eq!(
            state.run(&source),
            Ok(format!(
                "false\tbad argument #{n} to 'math.{name}' (number expected, got string)\n"
            )),
            "{source}"
        );
    }
    // A numeric string is no number to `tointeger`, which returns fail for it, as for any value
    // that isn't a number.
    assert_eq!(
        state.run("print(math.tointeger('8'), math.tointeger('8.0'), math.type('8'))"),
        Ok("nil\tnil\tnil\n".to_owned())
    );
}

#[test]
fn no_math_function_takes_a_float_for_an_integer() {
    // PUC-Rio takes a float with an integer value; Lunaferra takes none (ADR-0024).
    let cases = [
        ("ult", "1.0, 2", 1),
        ("ult", "1, 2.0", 2),
        ("ldexp", "1, 2.0", 2),
        ("random", "2.0", 1),
        ("random", "1.0, 2", 1),
        ("random", "1, 2.0", 2),
        ("randomseed", "1.0", 1),
        ("randomseed", "1, 2.0", 2),
    ];
    let mut state = State::new();
    for (name, arguments, n) in cases {
        let source = format!("print(pcall(math.{name}, {arguments}))");
        assert_eq!(
            state.run(&source),
            Ok(format!(
                "false\tbad argument #{n} to 'math.{name}' (integer expected, got float)\n"
            )),
            "{source}"
        );
    }
}

#[test]
fn random_ranges_start_at_0_and_stop_before_their_end() {
    // `math.random(n)` is from 0 to n - 1 and `math.random(m, n)` from m to n - 1, so a range
    // of one integer gives it each time, and one of none is empty.
    let mut state = State::new();
    assert_eq!(
        state.run(
            "local seen = {} \
             for _ = 1, 200 do seen[math.random(3)] = true end \
             print(seen[0], seen[1], seen[2], seen[3]) \
             local top = math.maxinteger \
             print(math.random(1), math.random(-5, -4), math.random(top - 1, top)) \
             print(pcall(math.random, 5, 5)) \
             print(pcall(math.random, -1))"
        ),
        Ok("true\ttrue\ttrue\tnil\n\
            0\t-5\t9223372036854775806\n\
            false\tbad argument #1 to 'math.random' (interval is empty)\n\
            false\tbad argument #1 to 'math.random' (interval is empty)\n"
            .to_owned())
    );
}

#[test]
fn the_first_seed_comes_from_the_state_s_seed() {
    // A state seeds `math.random` with the first seed its heap makes and 0, so two states with
    // the same seed draw the same numbers, and states with other seeds draw others (ADR-0064).
    for seed in [0, 1, 0x5eed] {
        let (first, _) = first_seeds(seed);
        let mut expected = seeded(first, 0);
        let drawn = State::with_seed(seed)
            .integers("return math.random(0), math.random(0), math.random(0)");
        let wanted: Vec<i64> = (0..3).map(|_| expected.next_u64().cast_signed()).collect();
        assert_eq!(drawn, wanted, "seed {seed}");
    }
    let draw = |seed| State::with_seed(seed).integers("return math.random(0)");
    assert_eq!(draw(7), draw(7));
    assert_ne!(draw(7), draw(8));
}

#[test]
fn randomseed_without_arguments_takes_the_next_seed_and_the_next_output() {
    // `math.randomseed()` takes the heap's next seed as n1 and the generator's next output as n2,
    // as PUC-Rio's takes `luaL_makeseed` and its next output, returns both, and seeds with them.
    let seed = 99;
    let (first, second) = first_seeds(seed);
    let next_output = seeded(first, 0).next_u64();
    let mut after = seeded(second, next_output);
    let results = State::with_seed(seed)
        .integers("local n1, n2 = math.randomseed() return n1, n2, math.random(0)");
    assert_eq!(
        results,
        [
            second.cast_signed(),
            next_output.cast_signed(),
            after.next_u64().cast_signed()
        ]
    );
}

#[test]
fn randomseed_with_integers_seeds_as_puc_rio_does() {
    // The words are n1, 255, n2, and 0, and the first 16 outputs are dropped, so a seed that a
    // host or a script picks gives PUC-Rio's numbers, a negative one read without a sign.
    let results = State::new().integers(
        "local a, b = math.randomseed(-1, 3) \
         return a, b, math.random(0), math.random(0)",
    );
    let mut generator = seeded(u64::MAX, 3);
    assert_eq!(
        results,
        [
            -1,
            3,
            generator.next_u64().cast_signed(),
            generator.next_u64().cast_signed()
        ]
    );
}

#[test]
fn random_draws_before_it_checks_its_arguments() {
    // A call that fails still advances the generator, as PUC-Rio's does.
    let results = State::new().integers(
        "math.randomseed(5) \
         pcall(math.random, 3, 1) \
         pcall(math.random, 1, 2, 3) \
         return math.random(0)",
    );
    let mut generator = seeded(5, 0);
    generator.next_u64();
    generator.next_u64();
    assert_eq!(results, [generator.next_u64().cast_signed()]);
}

#[test]
fn min_and_max_count_a_unit_for_each_argument_after_the_first() {
    // Each argument after the first is one comparison; the other functions do a fixed amount of
    // work and count none (ADR-0064).
    let hundred = vec!["1"; 100].join(", ");
    for (name, arguments, expected) in [
        ("max", "1".to_owned(), 0),
        ("max", "1, 2".to_owned(), 1),
        ("max", hundred.clone(), 99),
        ("min", "3, 2, 1".to_owned(), 2),
        ("min", hundred, 99),
        ("floor", "2.5".to_owned(), 0),
        ("sin", "1".to_owned(), 0),
        ("random", "1, 10".to_owned(), 0),
        ("randomseed", "42".to_owned(), 0),
        ("fmod", "7, 3".to_owned(), 0),
        ("ldexp", "1, 4000".to_owned(), 0),
    ] {
        assert_eq!(units(name, &arguments), expected, "{name}({arguments})");
    }
}

#[test]
fn min_and_max_raise_what_a_comparison_raises() {
    // They compare as `<` does, so values that `<` can't compare raise its error, and `__lt`
    // decides for values that have one.
    let mut state = State::new();
    assert_eq!(
        state.run(
            "print(pcall(math.max, 1, {})) \
             print(pcall(math.min, 1, 'a')) \
             print(pcall(math.max)) \
             local mt = {__lt = function(a, b) return a.n < b.n end} \
             local a, b = setmetatable({n = 1}, mt), setmetatable({n = 2}, mt) \
             print(math.max(a, b) == b, math.min(a, b) == a, math.max('a', 'b'))"
        ),
        Ok("false\tattempt to compare number with table\n\
            false\tattempt to compare string with number\n\
            false\tbad argument #1 to 'math.max' (value expected)\n\
            true\ttrue\tb\n"
            .to_owned())
    );
}
