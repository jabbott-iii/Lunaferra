//! Generation: how a run makes its input when its target has a generator, such as the parser,
//! whose generator writes valid Lunaferra programs, or the `chunk` target, whose generator writes
//! the precompiled chunks of valid programs.
//!
//! A target without a generator mutates its corpus on every run, in [`mutate`]. A target with
//! one makes each run's input in one of three ways, each about as likely as the others:
//!
//! - **A program:** the generator writes a valid program, or a valid chunk, which reaches deep
//!   into the code that reads it, such as the compact tree that only a source with no error gets.
//! - **A mutated program:** the generator writes a program or a chunk, and one to eight edits
//!   change it, as [`mutate`] changes a corpus input, so the input is nearly valid and reaches the
//!   parser's recovery from each error, or each refusal of the chunk reader and the verifier.
//! - **A mutated corpus input**, as for a target without a generator.
//!
//! Run `n` of a campaign from seed `s` draws every choice from an [`Xoshiro256StarStar`] seeded
//! with `s + n`, as [`mutate`] does: the first picks the way, and the generator's [`Source`] takes
//! its seed from the next number drawn. So a run's seed makes its input again.

use lunaferra_testkit::{Source, Xoshiro256StarStar};

use crate::mutate::{edit, index, mutate};
use crate::target::Target;

/// Makes the input of the run whose seed is `seed` for `target`, from `corpus`, which must hold
/// at least one input.
pub(crate) fn input(target: &Target, corpus: &[Vec<u8>], seed: u64) -> Vec<u8> {
    match target.generate {
        Some(generator) => generate(generator, corpus, seed),
        None => mutate(corpus, seed),
    }
}

/// Makes the input of the run whose seed is `seed` in one of the three ways, with `generator`
/// writing the programs.
fn generate(generator: fn(&mut Source) -> Vec<u8>, corpus: &[Vec<u8>], seed: u64) -> Vec<u8> {
    let mut random = Xoshiro256StarStar::from_seed(seed);
    match random.below(3) {
        0 => program(generator, &mut random),
        1 => {
            let program = program(generator, &mut random);
            edit(&mut random, program, corpus)
        }
        _ => {
            let input = corpus[index(&mut random, corpus.len())].clone();
            edit(&mut random, input, corpus)
        }
    }
}

/// Writes a program with `generator`, from a seed drawn from `random`.
fn program(generator: fn(&mut Source) -> Vec<u8>, random: &mut Xoshiro256StarStar) -> Vec<u8> {
    generator(&mut Source::from_seed(random.next_u64()))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use lunaferra_testkit::{Source, Xoshiro256StarStar};

    use super::{generate, input};
    use crate::mutate::{MAX_EDITS, mutate};
    use crate::target::{self, Target};

    /// A generator that writes 100 `P`s, whatever its choices.
    fn hundred(_: &mut Source) -> Vec<u8> {
        b"P".repeat(100)
    }

    /// A generator that writes one choice of up to 10 digits, so each seed writes its own.
    fn number(source: &mut Source) -> Vec<u8> {
        source.below(1 << 32).to_string().into_bytes()
    }

    /// The way that the run whose seed is `seed` makes its input: its first choice.
    fn way(seed: u64) -> u64 {
        Xoshiro256StarStar::from_seed(seed).below(3)
    }

    fn with_generator(generator: fn(&mut Source) -> Vec<u8>) -> Target {
        Target {
            name: "generated",
            about: "",
            replays_as: target::Kind::Passed,
            run: target::find("fixture-panic").unwrap().run,
            generate: Some(generator),
        }
    }

    #[test]
    fn mutates_the_corpus_alone_for_a_target_without_a_generator() {
        let target = target::find("fixture-panic").unwrap();
        let corpus = [b"FUZ".to_vec(), b"a longer input".to_vec()];
        for seed in 0..100 {
            assert_eq!(input(target, &corpus, seed), mutate(&corpus, seed));
        }
    }

    #[test]
    fn makes_the_same_input_from_the_same_seed() {
        let target = with_generator(number);
        let corpus = [b"FUZ".to_vec()];
        for seed in 0..100 {
            assert_eq!(input(&target, &corpus, seed), input(&target, &corpus, seed));
        }
    }

    #[test]
    fn makes_each_input_in_the_way_its_first_choice_picks() {
        // The corpus input is empty, and each edit adds at most one byte, so an edited corpus input
        // has at most `MAX_EDITS` bytes, while an edited program starts from 100.
        let corpus = [Vec::new()];
        let program = "P".repeat(100).into_bytes();
        let mut ways = [0; 3];
        let mut longer = false;
        for seed in 0..3000 {
            let input = generate(hundred, &corpus, seed);
            let length = u64::try_from(input.len()).unwrap();
            let way = way(seed);
            match way {
                0 => assert_eq!(input, program, "seed {seed}"),
                1 => {
                    assert!(length <= 100 + MAX_EDITS, "seed {seed}: {input:?}");
                    longer |= length > 100;
                }
                _ => assert!(length <= MAX_EDITS, "seed {seed}: {input:?}"),
            }
            ways[usize::try_from(way).unwrap()] += 1;
        }
        // Each way is about as likely as the others, and an edited program can grow.
        assert!(
            ways.iter().all(|&count| (900..=1100).contains(&count)),
            "{ways:?}"
        );
        assert!(longer);
    }

    #[test]
    fn writes_each_program_from_a_seed_of_its_own() {
        let corpus = [Vec::new()];
        let programs: Vec<Vec<u8>> = (0..300)
            .filter(|&seed| way(seed) == 0)
            .map(|seed| generate(number, &corpus, seed))
            .collect();
        let distinct: BTreeSet<&Vec<u8>> = programs.iter().collect();
        assert!(programs.len() > 50, "{}", programs.len());
        assert_eq!(distinct.len(), programs.len());
    }
}
