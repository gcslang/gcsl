---
title: Syntax and operators
type: reference
description: Every operator and keyword, the ways to write a value or a type, and where a line ends.
---

## Operators

From the loosest to the tightest. Parentheses change the order.

| Operator | What it does |
| --- | --- |
| `or` | Either is true |
| `and` | Both are true |
| `not a` | Turns `true` into `false`, and the other way round |
| `==` `!=` `<` `<=` `>` `>=` | Compare |
| `in` `not in` | Whether a list, string, object or range has something |
| `is` | Whether a value fits a type |
| `\|` | Either type |
| `??` | The value on the left, or the one on the right if that is `none` |
| `..` `..=` | A range, without or with its end |
| `+` `-` | Add or join, and subtract |
| `*` `/` `//` `%` | Multiply, divide, divide and round down, and the remainder |
| `-a` | Negate |
| `**` | Raise to a power |
| `.` `?.` `[…]` `(…)` | Read a field, read one that may be missing, read an item, call |

- **Put a space on each side.** A name may contain `-` and `+`, so `a-b` is one name. Ranges and a minus sign in front
  of a number don't need spaces.
- **Comparisons can be chained** if they point the same way, as in `0 <= size < 100`. Those on the same row as `is`,
  `in` and `==` can't be mixed without parentheses.
- **`a / b` always gives a `Float`.** Use `//` for a whole number.
- **`-2 ** 2` is -4**, because the power comes first. `2 ** 3 ** 2` is `2 ** 9`.
- **Only booleans are true or false.** `1 and true` is an error.
- **Values of unrelated types can't be compared.** `1 == true` is an error, not `false`. Ranges can't be compared at
  all.

## Give a type an operator

[Implement the trait](~gcsl/reusable-code/traits) for the type on the left, or for `in`, on the right:

| For | Implement | With the method |
| --- | --- | --- |
| `a + b` | `Add<Other, Result>` | `fn add(other: Other): Result` |
| `a - b` | `Subtract<Other, Result>` | `fn subtract(other: Other): Result` |
| `a * b` | `Multiply<Other, Result>` | `fn multiply(other: Other): Result` |
| `a / b` | `Divide<Other, Result>` | `fn divide(other: Other): Result` |
| `a // b` | `FloorDivide<Other, Result>` | `fn floorDivide(other: Other): Result` |
| `a % b` | `Remainder<Other, Result>` | `fn remainder(other: Other): Result` |
| `a ** b` | `Power<Other, Result>` | `fn power(other: Other): Result` |
| `-a` | `Negate<Result>` | `fn negate(): Result` |
| `a and b` | `And<Other, Result>` | `fn both(other: Other): Result` |
| `a or b` | `Or<Other, Result>` | `fn either(other: Other): Result` |
| `not a` | `Not<Result>` | `fn invert(): Result` |
| `<` `<=` `>` `>=` | `Comparable` | `fn compare(other: This): Int` |
| `==` `!=` | `Equatable` | `fn equalBy(): Any`, the value to compare instead |
| `a in b` | `Contains<Item>` | `fn contains(item: Item): Bool` |
| `a[key]` | `Index<Key, Value>` | `fn at(key: Key): Value` |
| `for`, `...a` | `Iterable<Item>` | `fn iterate(): Iterator<Item>`, such as a list |
| `"{a}"` | `ToString` | `fn toString(): String` |
| A printed result | `Debug` | `fn debugString(): String` |

`This` is the type that you're writing the `impl` for. `Iterable` gives your type all the [list
methods](~gcsl/built-in-methods/lists).

## Statements

| Statement | What it does |
| --- | --- |
| `name = value` | Make a field |
| `let name = value` | Make a name that the object doesn't have |
| `let mut name = value` | Make a name that can change. Without `let`, it's a field too |
| `name := value` | Change it. Also `+=`, `-=`, `*=`, `/=`, `//=`, `%=` and `**=` |
| `name: Type = value` | Say its type |
| `a.b = value` | Make the field `b` of an object `a` |
| `["any text"] = value` | Make a field whose name is a value |
| `let { name, days } = object` | [Take an object apart](~gcsl/values/objects). `let [first, ...rest] = list` does it to a list |
| `...object` | Copy every field in. In a list, it copies every item |
| `# text` | A comment, up to the end of the line |

## Values

| Value | What it is |
| --- | --- |
| `42`, `1_000_000`, `0xff`, `0o17`, `0b101` | Whole numbers |
| `1.5`, `2.5e-3` | Decimals |
| `true`, `false`, `none` | The two booleans, and nothing at all |
| `"text with {value}"` | [Text](~gcsl/values/text). Double a brace to write one |
| `"""…"""` | Text over several lines, or with quotes in it |
| `r"…"` | Text exactly as written |
| `re"…"` | A [regular expression](~gcsl/standard-modules/regular-expressions) |
| `cmd"…"` | A list of the words, for [running a command](~gcsl/scripts/run-a-command) |
| `[1, 2]` | A list |
| `{ a = 1; b = 2 }` | An object |
| `0..5`, `0..=5` | A range |
| `n => n + 1`, `(a, b) => a + b`, `() => 1` | A function without a name |
| `Name{ value }`, `Name{ field = value }` | A value of a type of your own |

## Types

| Type | What it is |
| --- | --- |
| `Int`, `Float`, `Bool`, `String`, `Bytes`, `Range`, `Regex` | The built-in types |
| `None` | The type of `none` |
| `Int?` | An `Int` or `none` |
| `Int \| String` | Either |
| `"disk" \| "nas"` | One of these values |
| `List<Int>` | A list |
| `[Int, String]` | A list of exactly these |
| `{ name: String; days?: Int }` | An object. `days` may be left out |
| `{ [String]: Int }` | An object with any names |
| `(Int, String): Bool` | A function. `(Int) -> Bool` may be [ordered](~gcsl/when-code-runs/ordered-code) |
| `Thunk<Int>` | Code that gives an `Int` [when it's needed](~gcsl/reusable-code/pass-code-around) |
| `Any`, `Never` | Everything, and nothing |
| `Object`, `Callable` | Any object, and any function |
| `Type<Int>` | A type itself, used as a value: `Int`, or one that fits inside it |
| `typeof value` | Whatever type `value` has |

To use a type as a value, write its name. One without a name needs `type` in front: `type { width: Int }`.

## Keywords

These can't be names, unless you write them in backticks, as in `` `match` ``:

`abort` `and` `assert` `break` `catch` `continue` `else` `false` `fn` `for` `if` `in` `is` `let` `match` `mut` `none`
`not` `or` `return` `this` `throw` `true` `try` `typeof` `while`

These are only special where they're used, and are ordinary names elsewhere:

`as` `default` `defer` `defkind` `distinct` `enum` `escaping` `export` `extern` `from` `impl` `implicit` `import`
`parallel` `property` `repeated` `sealed` `static` `throws` `trait` `type`

## Where a line ends

A line break ends a statement, and `;` does so within a line. A statement goes on to the next line if:

- the line ends with an operator, `=` or `:=`,
- the next line starts with a dot, `*`, `/`, `//`, `%`, `**`, a comparison, `and`, `or`, `else` or `catch`,
- or it's inside `(…)` or `[…]`.

A line that starts with `+`, `-` or `[` begins something new. Put the `+` or `-` at the end of the line before. A `\` at
the end of any line joins it to the next.
