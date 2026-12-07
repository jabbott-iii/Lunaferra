# Subsystem: `lunaferra-math`

`lunaferra-math` computes the floating-point functions that IEEE 754, the floating-point standard,
doesn't define exactly, such as sine, the exponential, the logarithm, and float powers. It uses
only the operations IEEE 754 does define exactly, so it gives the same bits on every target
(ADR-0027: six platforms, and the same results on each). The compiler's constant folding, the
VM's `**`, the JIT, and the `math` library all call it, so a value never depends on which of them
computed it. Its accuracy and its place as a crate of its own come from ADR-0028. Built in M2.19
as described here.

## Why a math library of Lunaferra's own

Rust's `f64::sin`, `f64::exp`, `f64::powf`, and their kin call each platform's math library:
glibc on Linux, Microsoft's on Windows, Apple's on macOS and iOS, Bionic on Android, and a
portable one on the web. IEEE 754 requires none of these functions to be correctly rounded, so the
libraries can differ in a result's last bit. A script that prints `math.sin(1)` with every digit,
or a game that replays a recorded run on another machine, would then see different results. The
basic operations, addition, subtraction, multiplication, division, and square root, are correctly
rounded on every target, so code built only from them gives the same bits everywhere. The cost is
a library to write and test, and results that can differ in the last bit from the C library that
PUC-Rio Lua uses.

## Functions

Each function takes and returns `f64`:

| Function | Lua names |
| :- | :- |
| `sin(x)`, `cos(x)`, `tan(x)` | `math.sin`, `math.cos`, `math.tan` |
| `asin(x)`, `acos(x)`, `atan(x)`, and `atan2(y, x)` | `math.asin`, `math.acos`, `math.atan` with one or two arguments |
| `exp(x)` | `math.exp` |
| `log(x)`, `log2(x)`, `log10(x)`, and `log_base(x, base)` | `math.log` with one or two arguments |
| `pow(x, y)` | `**` when either operand is a float |

Two of them follow Lua 5.5's own code where it differs from a plain call to the C library:

- `log_base(x, 2)` is `log2(x)`, and `log_base(x, 10)` is `log10(x)`, as `math.log` chooses them.
  For any other base, when `x` and the base are both positive, finite, and not 1, `log_base` is
  within one ulp of the exact logarithm, unlike Lua's `log(x) / log(base)`, which rounds three
  times. For other inputs it is `log(x) / log(base)`, so `log_base(3, 1)` is `inf`, as in Lua.
- `pow(x, 2)` is `x * x`, as in Lua 5.5's `luai_numpow`.

`math.sqrt`, `math.floor`, `math.ceil`, `math.fmod`, `math.abs`, `math.modf`, `math.frexp`, and
`math.ldexp` need no entry: IEEE 754 defines each of them exactly, so the VM and the library compute
them directly. `math.ldexp` multiplies by powers of two, as musl's `scalbn` does, so a result among
the subnormal numbers rounds once, and `math.deg` and `math.rad` are one multiplication each, which
IEEE 754 rounds exactly too. Since M3.7, the `math` library of `lunaferra-stdlib` calls each
function in the table above for its Lua names ([`stdlib.md`](stdlib.md#libraries)).

## Accuracy and method

- Each result is within one unit in the last place (ulp) of the exact value: the distance between
  the result and the true value is less than the gap between two adjacent floats there.
- The code uses only `+`, `-`, `*`, `/`, and `sqrt` on `f64`, and integer operations. It never
  calls a platform's library, never uses fused multiply-add, and never depends on the order a
  compiler might choose, because Rust doesn't reorder floating-point operations. It also rounds
  to an integer and builds powers of two from the bits of a float, since some targets call a
  library for `f64::floor` or a cast from a float to an integer.
- Constants, such as the coefficients of each polynomial and the tables, are written as exact bit
  patterns, so no decimal conversion can round them differently.
- Trigonometric functions reduce large arguments exactly, so `math.sin(1e300)` is as accurate as
  `math.sin(1)`.
- Special values follow Annex F of the C standard, as the C library PUC-Rio uses does: for
  example, `pow(1, nan)` is 1, and `exp(-inf)` is 0. The VM's `**` raises no error for any of
  these results, so `0 ** -1` is `inf` (ADR-0047: `**` keeps the results of IEEE 754).
- Every NaN result is the quiet NaN with bits `0x7ff8_0000_0000_0000`, whatever NaN came in.
  Processors give a NaN made by arithmetic different signs, and IEEE 754 lets an operation pass on
  any NaN it was given, so returning one constant is what keeps a NaN result's bits the same on
  every target.

## How each function is computed

Each value is carried until its last step as a double-double, the unevaluated sum of two floats
`hi + lo`, which holds about 106 bits. The error-free steps that build one, Knuth's two-sum and
Dekker's product with Veltkamp's split, use only addition, subtraction, and multiplication. Each
function then rounds once, when it adds `hi` and `lo`, so its error is that rounding's half an ulp
plus the small error of the double-double before it. The module documentation of each function
gives its error analysis; in brief:

| Functions | Method | Error before the last rounding |
| :- | :- | :- |
| `sin`, `cos`, `tan` | Reduce `x` to `q π/2 + r` with `\|r\|` at most π/4, then `r - r^3/6` or `1 - r^2/2` in double-double plus a Taylor series to `r^17` or `r^18`; `tan` divides the two | Under 0.1 ulp |
| `asin`, `acos`, `atan`, `atan2` | `atan(t)` for `t` from 0 to 1 as `atan(c) + atan(u)`, with `c` the nearest of `j/16` from a table of 17 and `\|u\|` at most 1/32; `asin` and `acos` find `sqrt(1 - x^2)` as a double-double | Under 0.03 ulp |
| `exp` | `2^(k/64) e^r` with `\|r\|` at most `ln 2 / 128`, from a table of 64 values of `2^(j/64)` and a Taylor polynomial of degree 6 | Under 0.03 ulp |
| `log`, `log2`, `log10`, `log_base` | `e ln 2 + ln c + 2 atanh((m - c) / (m + c))` for `x = 2^e m`, with `c` the nearest of `k/128` from a table of 91 and five terms of the series | Under 2^-68 relative |
| `pow` | `exp` of the double-double `y ln \|x\|` | Under 0.05 ulp |

Reduction for sine, cosine, and tangent follows Payne and Hanek for every `|x|` above π/4: it
multiplies the 53-bit significand of `x` by the 192 bits of 2/π that matter for its exponent, in
integer arithmetic, from a table of the first 1,280 bits. The nearest any float comes to a
multiple of π/2 is about 2^-61, for 6381956970095103 × 2^797, so the 128 bits it keeps of the
fraction give `r` at least 66 correct bits.

A result of `exp` or `pow` below 2^-1022, the smallest normal float, rounds twice: once to 53
bits, and once when it is scaled into the subnormal range. That keeps it within 0.76 ulp rather
than about 0.55.

## Invariants

1. For every input in the stored file, each function gives the bits stored for it, on every
   target.
2. For every stored input, each result is within one ulp of the exact value the file records.
3. Each function is pure: the same input gives the same bits every time, and no input panics.
4. Special values follow Annex F of the C standard.
5. Every NaN result has the bits `0x7ff8_0000_0000_0000`.

## Tests

- Invariants 1 and 2: `crates/math/tests/stored.rs` checks `crates/math/tests/stored.txt`, which the
  test compiles in, so it runs the same way on a device or in a simulator. Each line of the file
  holds a function, its inputs, the exact result to 40 significant digits, and the bits of
  Lunaferra's result, as the file's header describes. The inputs include zeros, subnormal numbers,
  the largest floats, `inf`, `nan`, and the inputs near which each function's result changes
  fastest, and a test fails if any function lacks one of these kinds. The test compares the
  stored exact value with the floats on either side of it exactly, with integer arithmetic. A
  contributor computes the exact values with any high-precision tool; the project doesn't depend
  on one. To add an input, append its line with any result bits, and the failing test prints the
  bits the function gives. The test runs on every target in CI from M3.18 on
  ([`03-platforms.md`](../03-platforms.md)).
- Invariants 3 and 5: `crates/math/tests/properties.rs` calls each function twice on generated
  inputs, every bit pattern among them, compares the bits, and checks that every NaN result is the
  one NaN. It also checks the symmetries of the exact functions: the odd ones change sign with
  their input, cosine is even, `exp` and `log` never decrease, and integer powers of two are exact.
- Invariant 4: `crates/math/tests/special_values.rs` has a test for each special case in Annex F,
  comparing bits, so the sign of a zero counts.
