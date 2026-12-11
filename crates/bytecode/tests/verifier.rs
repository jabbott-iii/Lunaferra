//! The verifier's rules, each broken alone: every test starts from a prototype that passes, changes
//! one thing, and checks that [`verify`] and [`read_chunk`] refuse it for that rule and no other,
//! with the message a user sees (invariant 3 of the bytecode spec).

use lunaferra_bytecode::{
    ByteRange, ChunkError, Constant, Detail, Error, HintType, I24, Instruction, LocalVar, Opcode,
    Prototype, Rule, TypeHint, U24, UpvalueDesc, VerifyError, read_chunk, verify, write_chunk,
};

/// A prototype of `code`, with four registers, and a line and a span for each word.
fn function(code: &[Instruction]) -> Prototype {
    let mut prototype = Prototype::default();
    prototype.code = code
        .iter()
        .map(|instruction| instruction.encode())
        .collect();
    prototype.max_registers = 4;
    prototype.debug.lines = vec![1; code.len()];
    prototype.debug.spans = vec![ByteRange { start: 0, end: 1 }; code.len()];
    prototype
}

/// An `EXTRA` word that holds `value`.
fn extra(value: u32) -> Instruction {
    Instruction::Extra {
        value: U24::new(value).expect("each test's value fits in 24 bits"),
    }
}

/// A `JMP` of `offset`.
fn jmp(offset: i32) -> Instruction {
    Instruction::Jmp {
        offset: I24::new(offset).expect("each test's offset fits in 24 bits"),
    }
}

/// A string constant.
fn string(text: &str) -> Constant {
    Constant::String(Box::from(text.as_bytes()))
}

/// Checks that `prototype` breaks `rule` in the prototype that `function` leads to, both when
/// verified and when read from a chunk, and that the error reads `message`.
fn refused(prototype: &Prototype, function: &[usize], rule: Rule, message: &str) {
    let error = verify(prototype).expect_err("the prototype breaks a rule");
    assert_eq!((error.function.as_slice(), error.rule), (function, rule));
    assert_eq!(error.to_string(), message);
    let chunk = write_chunk(prototype, Detail::Full);
    assert_eq!(
        read_chunk(&chunk, u64::MAX),
        Err(ChunkError::Invalid(error))
    );
}

/// Checks that `prototype` breaks `rule` in the main function, as [`refused`] does, with the
/// rule's own message after `invalid code in the main function: `.
fn refused_in_main(prototype: &Prototype, rule: Rule, message: &str) {
    refused(
        prototype,
        &[],
        rule,
        &format!("invalid code in the main function: {message}"),
    );
}

/// A prototype that uses every kind of operand the rules check, and passes them all: a `LOADKX`
/// and its `EXTRA` word, a name checked before it's read, a global, a child that captures a
/// register and an upvalue, a test and its jump, a numeric and a generic loop, and debug
/// information with a local, upvalue names, and a hint.
fn valid() -> Prototype {
    let mut child = function(&[Instruction::Return0]);
    child.upvalues = vec![UpvalueDesc::Register(3), UpvalueDesc::Upvalue(0)];
    child.debug.upvalue_names = vec![Box::from("r"), Box::from("u")];
    let mut main = function(&[
        Instruction::LoadKx { dst: 0 },
        extra(1),
        Instruction::CheckAssigned { src: 0, name: 1 },
        Instruction::GetTabUp {
            dst: 1,
            upvalue: 0,
            key: 0,
        },
        Instruction::Closure { dst: 3, child: 0 },
        Instruction::Test {
            src: 0,
            jump_if: true,
        },
        jmp(0),
        Instruction::ForPrep { base: 0, skip: 0 },
        Instruction::ForLoop { base: 0, back: 1 },
        Instruction::TForPrep { base: 0, skip: 0 },
        Instruction::TForCall {
            base: 0,
            results: 1,
        },
        Instruction::TForLoop { base: 0, back: 2 },
        Instruction::Return0,
    ]);
    main.max_registers = 8;
    main.params = 2;
    main.constants = vec![string("x"), Constant::Integer(70_000)];
    main.upvalues = vec![UpvalueDesc::Upvalue(0)];
    main.debug.upvalue_names = vec![Box::from("_ENV")];
    main.debug.locals = vec![LocalVar {
        name: Box::from("x"),
        register: 7,
        start: 0,
        end: 13,
    }];
    main.hints = vec![TypeHint {
        register: 7,
        start: 13,
        end: 13,
        ty: HintType::Integer,
    }];
    main.children = vec![child];
    main
}

#[test]
fn a_prototype_that_follows_every_rule_passes_and_reads_back() {
    let main = valid();
    assert_eq!(verify(&main), Ok(()));
    let chunk = write_chunk(&main, Detail::Full);
    assert_eq!(read_chunk(&chunk, u64::MAX), Ok(main));
}

#[test]
fn a_prototype_without_debug_information_passes() {
    let mut main = valid();
    main.debug.lines.clear();
    main.debug.spans.clear();
    main.debug.upvalue_names.clear();
    assert_eq!(verify(&main), Ok(()));
}

#[test]
fn a_frame_too_small_for_the_parameters_is_refused() {
    let mut main = function(&[Instruction::Return0]);
    main.params = 5;
    refused_in_main(
        &main,
        Rule::Params {
            params: 5,
            registers: 4,
        },
        "a frame of 4 registers can't hold 5 parameters",
    );
}

#[test]
fn a_word_with_an_opcode_no_instruction_has_is_refused() {
    let mut main = function(&[Instruction::Return0, Instruction::Return0]);
    main.code[0] = 93;
    refused_in_main(
        &main,
        Rule::Undecodable {
            pc: 0,
            error: Error::UnknownOpcode { byte: 93 },
        },
        "word 0 is no instruction: byte 93 names no opcode",
    );
    let error = verify(&main).unwrap_err();
    assert_eq!(
        std::error::Error::source(&error).map(ToString::to_string),
        Some("byte 93 names no opcode".to_owned())
    );
}

#[test]
fn a_word_that_sets_an_unused_operand_is_refused() {
    let mut main = function(&[Instruction::Return0]);
    main.code[0] |= 1 << 8;
    refused_in_main(
        &main,
        Rule::Undecodable {
            pc: 0,
            error: Error::InvalidOperand {
                opcode: Opcode::Return0,
                word: main.code[0],
            },
        },
        "word 0 is no instruction: word 0x0000014f sets an operand that `RETURN0` doesn't allow",
    );
}

#[test]
fn a_specialized_opcode_is_refused() {
    for byte in [128, 255] {
        let mut main = function(&[Instruction::Return0, Instruction::Return0]);
        main.code[1] = u32::from(byte);
        refused_in_main(
            &main,
            Rule::Specialized { pc: 1, byte },
            &format!("word 1 holds byte {byte}, an opcode that exists only inside a state"),
        );
    }
}

#[test]
fn a_loadkx_without_its_extra_word_is_refused() {
    let mut main = function(&[Instruction::LoadKx { dst: 0 }, Instruction::Return0]);
    main.constants = vec![Constant::Nil];
    refused_in_main(
        &main,
        Rule::MissingExtra { pc: 0 },
        "instruction 0 takes an EXTRA word that doesn't follow it",
    );
}

#[test]
fn a_setlist_at_the_end_of_the_code_is_refused_for_its_missing_extra_word() {
    let main = function(&[Instruction::SetList { table: 0, count: 1 }]);
    refused_in_main(
        &main,
        Rule::MissingExtra { pc: 0 },
        "instruction 0 takes an EXTRA word that doesn't follow it",
    );
}

#[test]
fn an_extra_word_after_an_instruction_that_takes_none_is_refused() {
    let main = function(&[
        Instruction::LoadNil { first: 0, count: 1 },
        extra(0),
        Instruction::Return0,
    ]);
    refused_in_main(
        &main,
        Rule::StrayExtra { pc: 1 },
        "word 1 is an EXTRA word after an instruction that takes none",
    );
}

#[test]
fn an_extra_word_at_the_start_is_refused() {
    refused_in_main(
        &function(&[extra(0), Instruction::Return0]),
        Rule::StrayExtra { pc: 0 },
        "word 0 is an EXTRA word after an instruction that takes none",
    );
}

#[test]
fn a_register_past_the_frame_is_refused() {
    let instruction = Instruction::Move { dst: 4, src: 0 };
    refused_in_main(
        &function(&[instruction, Instruction::Return0]),
        Rule::Register { pc: 0, instruction },
        "instruction 0, MOVE, names a register past the frame",
    );
}

#[test]
fn each_register_an_instruction_names_counts_against_the_frame() {
    // Each instruction names one register past a frame of four, alone among its operands.
    let past = [
        Instruction::LoadNil { first: 3, count: 2 },
        Instruction::Call {
            func: 0,
            args: 1,
            results: 6,
        },
        Instruction::Call {
            func: 4,
            args: 0,
            results: 0,
        },
        Instruction::Return {
            first: 4,
            values: 0,
        },
        Instruction::Return {
            first: 2,
            values: 4,
        },
        Instruction::Vararg { dst: 4, results: 0 },
        Instruction::VarargTab {
            dst: 0,
            table: 4,
            results: 2,
        },
        Instruction::Method {
            dst: 3,
            object: 0,
            key: 0,
        },
        Instruction::SetList { table: 0, count: 4 },
        Instruction::Append { list: 1, count: 3 },
        Instruction::Join { first: 1, count: 4 },
        Instruction::TForCall {
            base: 0,
            results: 1,
        },
        Instruction::TailCall { func: 2, args: 3 },
    ];
    for instruction in past {
        let mut main = function(&[instruction, extra(0), Instruction::Return0]);
        main.constants = vec![string("m")];
        if !matches!(instruction, Instruction::SetList { .. }) {
            main.code.remove(1);
            main.debug.lines.pop();
            main.debug.spans.pop();
        }
        let error = verify(&main).unwrap_err();
        assert_eq!(error.rule, Rule::Register { pc: 0, instruction });
    }
    // The same instructions with one register fewer pass, and a count of 1, which names no value,
    // names no register.
    let within = [
        Instruction::LoadNil { first: 3, count: 1 },
        Instruction::Call {
            func: 0,
            args: 1,
            results: 5,
        },
        Instruction::Return {
            first: 9,
            values: 1,
        },
        Instruction::Vararg { dst: 9, results: 1 },
    ];
    for instruction in within {
        assert_eq!(
            verify(&function(&[instruction, Instruction::Return0])),
            Ok(())
        );
    }
}

#[test]
fn a_constant_that_isnt_there_is_refused() {
    refused_in_main(
        &function(&[
            Instruction::LoadK {
                dst: 0,
                constant: 0,
            },
            Instruction::Return0,
        ]),
        Rule::Constant { pc: 0, index: 0 },
        "instruction 0 names constant 0, which doesn't exist",
    );
}

#[test]
fn a_loadkx_whose_extra_word_names_a_constant_that_isnt_there_is_refused() {
    let mut main = function(&[
        Instruction::LoadKx { dst: 0 },
        extra(1),
        Instruction::Return0,
    ]);
    main.constants = vec![Constant::Nil];
    refused_in_main(
        &main,
        Rule::Constant { pc: 0, index: 1 },
        "instruction 0 names constant 1, which doesn't exist",
    );
}

#[test]
fn a_field_name_that_isnt_a_string_is_refused() {
    let mut main = function(&[
        Instruction::GetField {
            dst: 0,
            table: 1,
            key: 0,
        },
        Instruction::Return0,
    ]);
    main.constants = vec![Constant::Integer(1)];
    refused_in_main(
        &main,
        Rule::NotAString { pc: 0, index: 0 },
        "instruction 0 names constant 0 as a name, which isn't a string",
    );
}

#[test]
fn a_variables_name_that_isnt_a_string_is_refused_and_a_name_of_index_0_names_none() {
    let mut main = function(&[
        Instruction::CheckGlobal { src: 0, name: 2 },
        Instruction::Return0,
    ]);
    main.constants = vec![string("x"), Constant::Boolean(true)];
    refused_in_main(
        &main,
        Rule::NotAString { pc: 0, index: 1 },
        "instruction 0 names constant 1 as a name, which isn't a string",
    );
    // A `Bx` of 0 means the name's index didn't fit, so no constant is named.
    let main = function(&[
        Instruction::CheckGlobal { src: 0, name: 0 },
        Instruction::Return0,
    ]);
    assert_eq!(verify(&main), Ok(()));
}

#[test]
fn an_upvalue_that_isnt_there_is_refused() {
    refused_in_main(
        &function(&[
            Instruction::SetUpval { src: 0, upvalue: 0 },
            Instruction::Return0,
        ]),
        Rule::Upvalue { pc: 0, index: 0 },
        "instruction 0 names upvalue 0, which doesn't exist",
    );
}

#[test]
fn a_child_that_isnt_there_is_refused() {
    refused_in_main(
        &function(&[
            Instruction::Closure { dst: 0, child: 0 },
            Instruction::Return0,
        ]),
        Rule::Child { pc: 0, index: 0 },
        "instruction 0 names child 0, which doesn't exist",
    );
}

#[test]
fn a_jump_past_the_end_before_the_start_or_onto_an_extra_word_is_refused() {
    let message = "instruction 0 jumps outside the code or onto an EXTRA word";
    refused_in_main(
        &function(&[jmp(1), Instruction::Return0]),
        Rule::Jump { pc: 0 },
        message,
    );
    refused_in_main(
        &function(&[jmp(-2), Instruction::Return0]),
        Rule::Jump { pc: 0 },
        message,
    );
    let mut main = function(&[
        jmp(1),
        Instruction::LoadKx { dst: 0 },
        extra(0),
        Instruction::Return0,
    ]);
    main.constants = vec![Constant::Nil];
    refused_in_main(&main, Rule::Jump { pc: 0 }, message);
}

#[test]
fn a_loop_that_jumps_outside_the_code_is_refused() {
    refused_in_main(
        &function(&[
            Instruction::ForPrep { base: 0, skip: 5 },
            Instruction::Return0,
        ]),
        Rule::Jump { pc: 0 },
        "instruction 0 jumps outside the code or onto an EXTRA word",
    );
    refused_in_main(
        &function(&[
            Instruction::LoadNil { first: 0, count: 1 },
            Instruction::TForLoop { base: 0, back: 3 },
            Instruction::Return0,
        ]),
        Rule::Jump { pc: 1 },
        "instruction 1 jumps outside the code or onto an EXTRA word",
    );
}

#[test]
fn a_skip_past_the_end_or_onto_an_extra_word_is_refused() {
    let message = "instruction 0 skips outside the code or onto an EXTRA word";
    refused_in_main(
        &function(&[Instruction::LFalseSkip { dst: 0 }, Instruction::Return0]),
        Rule::Skip { pc: 0 },
        message,
    );
    let mut main = function(&[
        Instruction::LFalseSkip { dst: 0 },
        Instruction::LoadKx { dst: 0 },
        extra(0),
        Instruction::Return0,
    ]);
    main.constants = vec![Constant::Nil];
    refused_in_main(&main, Rule::Skip { pc: 0 }, message);
}

#[test]
fn a_test_without_a_jmp_after_it_is_refused() {
    refused_in_main(
        &function(&[
            Instruction::Eq {
                lhs: 0,
                rhs: 1,
                jump_if: false,
            },
            Instruction::LoadNil { first: 0, count: 1 },
            Instruction::Return0,
        ]),
        Rule::NoJmp { pc: 0 },
        "test 0 isn't followed by a JMP",
    );
}

#[test]
fn every_test_needs_its_jmp() {
    let tests = [
        Instruction::Eq {
            lhs: 0,
            rhs: 1,
            jump_if: true,
        },
        Instruction::Lt {
            lhs: 0,
            rhs: 1,
            jump_if: true,
        },
        Instruction::Le {
            lhs: 0,
            rhs: 1,
            jump_if: true,
        },
        Instruction::EqK {
            lhs: 0,
            constant: 0,
            jump_if: true,
        },
        Instruction::EqI {
            lhs: 0,
            value: 1,
            jump_if: true,
        },
        Instruction::LtI {
            lhs: 0,
            value: 1,
            jump_if: true,
        },
        Instruction::LeI {
            lhs: 0,
            value: 1,
            jump_if: true,
        },
        Instruction::GtI {
            lhs: 0,
            value: 1,
            jump_if: true,
        },
        Instruction::GeI {
            lhs: 0,
            value: 1,
            jump_if: true,
        },
        Instruction::In {
            lhs: 0,
            rhs: 1,
            jump_if: true,
        },
        Instruction::Is {
            lhs: 0,
            rhs: 1,
            jump_if: true,
        },
        Instruction::Test {
            src: 0,
            jump_if: true,
        },
        Instruction::TestSet {
            dst: 0,
            src: 1,
            jump_if: true,
        },
    ];
    for test in tests {
        let mut main = function(&[test, Instruction::Return0, Instruction::Return0]);
        main.constants = vec![Constant::Nil];
        assert_eq!(verify(&main).unwrap_err().rule, Rule::NoJmp { pc: 0 });
        let mut main = function(&[test, jmp(0), Instruction::Return0]);
        main.constants = vec![Constant::Nil];
        assert_eq!(verify(&main), Ok(()));
    }
}

#[test]
fn a_forprep_that_skips_to_no_forloop_is_refused() {
    refused_in_main(
        &function(&[
            Instruction::ForPrep { base: 0, skip: 0 },
            Instruction::Return0,
            Instruction::Return0,
        ]),
        Rule::Unpaired { pc: 0 },
        "instruction 0 doesn't pair with the other instructions of its loop",
    );
}

#[test]
fn a_forloop_after_no_forprep_is_refused() {
    refused_in_main(
        &function(&[
            Instruction::LoadNil { first: 0, count: 1 },
            Instruction::ForLoop { base: 0, back: 1 },
            Instruction::Return0,
        ]),
        Rule::Unpaired { pc: 1 },
        "instruction 1 doesn't pair with the other instructions of its loop",
    );
}

#[test]
fn a_tforprep_whose_tforcall_has_another_base_is_refused() {
    let mut main = function(&[
        Instruction::TForPrep { base: 0, skip: 0 },
        Instruction::TForCall {
            base: 1,
            results: 1,
        },
        Instruction::TForLoop { base: 0, back: 2 },
        Instruction::Return0,
    ]);
    main.max_registers = 8;
    refused_in_main(
        &main,
        Rule::Unpaired { pc: 0 },
        "instruction 0 doesn't pair with the other instructions of its loop",
    );
}

#[test]
fn a_tforprep_without_its_tforloop_is_refused() {
    let mut main = function(&[
        Instruction::TForPrep { base: 0, skip: 0 },
        Instruction::TForCall {
            base: 0,
            results: 1,
        },
        Instruction::Return0,
        Instruction::Return0,
    ]);
    main.max_registers = 8;
    refused_in_main(
        &main,
        Rule::Unpaired { pc: 0 },
        "instruction 0 doesn't pair with the other instructions of its loop",
    );
}

#[test]
fn a_tforloop_after_no_tforprep_is_refused() {
    let mut main = function(&[
        Instruction::LoadNil { first: 0, count: 1 },
        Instruction::TForCall {
            base: 0,
            results: 1,
        },
        Instruction::TForLoop { base: 0, back: 2 },
        Instruction::Return0,
    ]);
    main.max_registers = 8;
    refused_in_main(
        &main,
        Rule::Unpaired { pc: 2 },
        "instruction 2 doesn't pair with the other instructions of its loop",
    );
}

#[test]
fn code_that_ends_without_a_return_is_refused() {
    refused_in_main(
        &function(&[Instruction::LoadNil { first: 0, count: 1 }]),
        Rule::NoReturn,
        "the code doesn't end with a return",
    );
    refused_in_main(
        &function(&[]),
        Rule::NoReturn,
        "the code doesn't end with a return",
    );
}

#[test]
fn each_return_ends_the_code() {
    for last in [
        Instruction::Return0,
        Instruction::Return1 { src: 0 },
        Instruction::Return {
            first: 0,
            values: 2,
        },
    ] {
        assert_eq!(verify(&function(&[last])), Ok(()));
    }
}

#[test]
fn a_line_missing_for_a_word_is_refused() {
    let mut main = function(&[Instruction::Return0, Instruction::Return0]);
    main.debug.lines.pop();
    refused_in_main(
        &main,
        Rule::Lines { lines: 1, words: 2 },
        "1 lines for 2 words of code",
    );
}

#[test]
fn a_span_missing_for_a_word_is_refused() {
    let mut main = function(&[Instruction::Return0, Instruction::Return0]);
    main.debug.spans.push(ByteRange::default());
    refused_in_main(
        &main,
        Rule::Spans { spans: 3, words: 2 },
        "3 spans for 2 words of code",
    );
}

#[test]
fn a_span_that_ends_before_it_starts_is_refused() {
    let mut main = function(&[Instruction::Return0]);
    main.debug.spans[0] = ByteRange { start: 3, end: 2 };
    refused_in_main(
        &main,
        Rule::Span { index: 0 },
        "span 0 ends before it starts",
    );
}

#[test]
fn a_local_outside_the_frame_or_the_code_is_refused() {
    let local = |register, start, end| LocalVar {
        name: Box::from("x"),
        register,
        start,
        end,
    };
    for broken in [local(4, 0, 1), local(0, 1, 0), local(0, 0, 2)] {
        let mut main = function(&[Instruction::Return0]);
        main.debug.locals = vec![local(3, 0, 1), broken];
        refused_in_main(
            &main,
            Rule::Local { index: 1 },
            "local 1 lies outside the frame or the code",
        );
    }
}

#[test]
fn upvalue_names_that_dont_match_the_upvalues_are_refused() {
    let mut main = function(&[Instruction::Return0]);
    main.upvalues = vec![UpvalueDesc::Upvalue(0), UpvalueDesc::Upvalue(1)];
    main.debug.upvalue_names = vec![Box::from("_ENV")];
    refused_in_main(
        &main,
        Rule::UpvalueNames {
            names: 1,
            upvalues: 2,
        },
        "1 upvalue names for 2 upvalues",
    );
}

#[test]
fn a_hint_outside_the_frame_or_the_code_is_refused() {
    let hint = |register, start, end| TypeHint {
        register,
        start,
        end,
        ty: HintType::Number,
    };
    for broken in [hint(4, 0, 1), hint(0, 1, 0), hint(0, 0, 2)] {
        let mut main = function(&[Instruction::Return0]);
        main.hints = vec![broken];
        refused_in_main(
            &main,
            Rule::Hint { index: 0 },
            "hint 0 lies outside the frame or the code",
        );
    }
}

#[test]
fn a_childs_upvalue_from_a_register_past_the_frame_is_refused() {
    let mut child = function(&[Instruction::Return0]);
    child.upvalues = vec![UpvalueDesc::Register(4)];
    let mut main = function(&[Instruction::Return0]);
    main.children = vec![child];
    refused_in_main(
        &main,
        Rule::ChildUpvalue {
            child: 0,
            upvalue: UpvalueDesc::Register(4),
        },
        "child 0 has the upvalue Register(4), which this function lacks",
    );
}

#[test]
fn a_childs_upvalue_from_an_upvalue_the_parent_lacks_is_refused() {
    let mut child = function(&[Instruction::Return0]);
    child.upvalues = vec![UpvalueDesc::Upvalue(0)];
    let mut main = function(&[Instruction::Return0]);
    main.children = vec![function(&[Instruction::Return0]), child];
    refused_in_main(
        &main,
        Rule::ChildUpvalue {
            child: 1,
            upvalue: UpvalueDesc::Upvalue(0),
        },
        "child 1 has the upvalue Upvalue(0), which this function lacks",
    );
}

#[test]
fn a_rule_broken_in_a_nested_function_names_the_path_to_it() {
    let mut inner = function(&[Instruction::Move { dst: 0, src: 1 }]);
    inner.debug.lines.clear();
    let mut child = function(&[Instruction::Return0]);
    child.children = vec![function(&[Instruction::Return0]), inner];
    let mut main = function(&[Instruction::Return0]);
    main.children = vec![function(&[Instruction::Return0]), child];
    refused(
        &main,
        &[1, 1],
        Rule::NoReturn,
        "invalid code in function 1.1: the code doesn't end with a return",
    );
    let error: VerifyError = verify(&main).unwrap_err();
    assert!(std::error::Error::source(&error).is_none());
}

#[test]
fn the_first_child_that_breaks_a_rule_is_the_one_named() {
    let broken = function(&[]);
    let mut main = function(&[Instruction::Return0]);
    main.children = vec![function(&[Instruction::Return0]), broken.clone(), broken];
    assert_eq!(verify(&main).unwrap_err().function, [1]);
}

#[test]
fn prototypes_nested_far_past_the_chunk_limit_verify_without_recursing() {
    let mut nested = function(&[Instruction::Return0]);
    for _ in 0..5_000 {
        let mut parent = function(&[Instruction::Return0]);
        parent.children = vec![nested];
        nested = parent;
    }
    assert_eq!(verify(&nested), Ok(()));
}
