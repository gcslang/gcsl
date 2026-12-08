//! The primitives and types supplied by the runtime.

mod bytes;
mod number;
mod text;

use std::sync::Arc;

use crate::{Float, Int, Need, Value, error::ErrorKind, types::RtType};

type Answer = Result<Value, ErrorKind>;

struct Primitive {
    name: &'static str,
    complete: &'static [usize],
    signature: fn() -> (Vec<RtType>, RtType),
    run: fn(&[Value]) -> Answer,
}

macro_rules! primitives {
    ($($(#[$doc:meta])* $kind:ident: $name:literal ($($param:expr),+) -> $result:expr,
        $complete:expr, $run:expr;)*) => {
        /// A primitive that an `extern "builtin" fn` can declare.
        #[derive(Clone, Copy, PartialEq, Eq, Debug)]
        pub enum Builtin {
            $($(#[$doc])* $kind,)*
        }

        const PRIMITIVES: &[Primitive] = &[$(Primitive {
            name: $name,
            complete: $complete,
            signature: || (vec![$($param),+], $result),
            run: $run,
        },)*];

        impl Builtin {
            /// The primitive declared under `name`.
            pub fn named(name: &str) -> Option<Self> {
                [$(Self::$kind,)*].into_iter().find(|builtin| builtin.name() == name)
            }
        }
    };
}

/// A type that an `extern "builtin" type` can declare: one the runtime
/// represents itself, with a [`Value`] and an [`RtType`] of its own.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum BuiltinType {
    /// `Bytes`: [`Value::Bytes`], [`RtType::Bytes`].
    Bytes,
}

impl BuiltinType {
    /// The type declared under `name`.
    pub fn named(name: &str) -> Option<Self> {
        match name {
            "Bytes" => Some(Self::Bytes),
            _ => None,
        }
    }

    /// Its runtime type.
    pub fn rt_type(self) -> RtType {
        match self {
            Self::Bytes => RtType::Bytes,
        }
    }
}

use RtType::{Any, Bool, Bytes, Float as FloatType, Int as IntType, Range, String as StringType};

primitives! {
    /// The debug form of a complete value.
    DebugString: "debugString"(Any) -> StringType, &[0], |args| Ok(Value::from(args[0].to_string()));
    /// Whether a value's `ToString`, if it has one, is its own type's
    /// rather than one its payload has: here, whether it carries no mark.
    /// Where the program has distinct types or members with an `impl` of
    /// their own, the checker gives them.
    HasOwnToString: "hasOwnToString"(Any) -> Bool, &[], |args| {
        Ok(Value::Bool(args[0].marks().next().is_none()))
    };
    /// The number of items in a list, whose end the machine reaches
    /// first.
    ListLength: "listLength"(list(Any)) -> IntType, &[], |args| {
        let Value::List(items) = args[0].plain_ref() else { unreachable!("a list") };
        Ok(length(items.len().expect("the machine reaches a list's end first")))
    };
    /// A list of a call of the function for each item, each made when it
    /// is needed: a list's `map`. Run by the machine, as the other list
    /// primitives are: they make lazy values.
    ListMap: "map"(list(Any), RtType::AnyCallable) -> list(Any), &[], by_machine;
    /// The items that pass the test, each tested when the list is reached
    /// as far as it: a list's `filter`.
    ListFilter: "filter"(list(Any), RtType::AnyCallable) -> list(Any), &[], by_machine;
    /// The items after the first `count`.
    ListSkip: "listSkip"(list(Any), IntType) -> list(Any), &[], by_machine;
    /// The first `count` items, or fewer.
    ListTake: "listTake"(list(Any), IntType) -> list(Any), &[], by_machine;
    /// Lists of `size` items, one after another, the last perhaps shorter.
    ListChunk: "listChunk"(list(Any), IntType) -> list(list(Any)), &[], by_machine;
    /// Every run of `size` neighbouring items.
    ListWindows: "listWindows"(list(Any), IntType) -> list(list(Any)), &[], by_machine;
    /// The first item and a list of the rest, or `none` for an empty list.
    ListNext: "listNext"(list(Any)) -> optional(RtType::Tuple([Any, list(Any)].into())),
        &[], by_machine;
    /// The items an iterator gives, pulled as the list is reached: the
    /// function gives the next item and the rest, or `none`.
    ListPulled: "listPulled"(Any, RtType::AnyCallable) -> list(Any), &[], by_machine;
    /// The number of code points in a string.
    StringLength: "stringLength"(StringType) -> IntType, &[], |args| {
        Ok(length(string(&args[0]).chars().count()))
    };
    /// Whether the string has the indicated prefix or suffix.
    StringEdge: "stringEdge"(StringType, StringType, Bool) -> Bool, &[], text::edge;
    /// The first or last position of a substring in code points.
    StringFind: "stringFind"(StringType, StringType, Bool) -> optional(IntType), &[], text::find;
    /// Whether the text has the indicated character property.
    StringClass: "stringClass"(StringType, words(&["whitespace", "alphabetic", "numeric", "ascii"])) -> Bool,
        &[], text::class;
    /// The string with a prefix or suffix removed if present.
    StringRemoveEdge: "stringRemoveEdge"(StringType, StringType, Bool) -> StringType,
        &[], text::remove_edge;
    /// The string with up to the given number of matches replaced.
    StringReplace: "stringReplace"(StringType, StringType, StringType, optional(IntType)) -> StringType,
        &[], text::replace;
    /// Case conversion or reversal by code point.
    StringTransform: "stringTransform"(StringType, words(&["upper", "lower", "reverse"])) -> StringType,
        &[], text::transform;
    /// Trims Unicode whitespace or a set of code points from either edge.
    StringTrim: "stringTrim"(StringType, optional(StringType), words(&["both", "start", "end"])) -> StringType,
        &[], text::trim;
    /// The repeated text, if its count and size are in range.
    StringRepeat: "stringRepeat"(StringType, IntType) -> optional(StringType), &[], text::repeat;
    /// Text padded to a given width if the padding can be made.
    StringPad: "stringPad"(StringType, IntType, StringType, Bool) -> optional(StringType), &[], text::pad;
    /// Text with its nonblank lines prefixed.
    StringIndent: "stringIndent"(StringType, StringType) -> StringType, &[], text::indent;
    /// Lines separated by LF or CRLF.
    StringLines: "stringLines"(StringType) -> list(StringType), &[], text::lines;
    /// The pieces separated by a literal separator or runs of Unicode whitespace.
    StringSplit: "stringSplit"(StringType, optional(StringType), optional(IntType)) -> list(StringType),
        &[], text::split;
    /// The Unicode scalar values of the characters.
    StringCodePoints: "stringCodePoints"(StringType) -> list(IntType), &[], text::code_points;
    /// Text made of valid Unicode scalar values.
    StringFromCodePoints: "stringFromCodePoints"(list(IntType)) -> optional(StringType),
        &[0], text::from_code_points;
    /// Text read as an integer in a given radix.
    ParseInt: "parseInt"(StringType, IntType) -> optional(IntType), &[], number::parse_int;
    /// Text read as a finite float.
    ParseFloat: "parseFloat"(StringType) -> optional(FloatType), &[], number::parse_float;
    /// A number converted to a float, if finite.
    NumberToFloat: "numberToFloat"(RtType::union([IntType, FloatType])) -> optional(FloatType),
        &[], number::to_float;
    /// A unary mathematical operation with a finite result.
    FloatMath: "floatMath"(FloatType, words(&["sqrt", "exp", "ln", "sin", "cos", "tan", "asin", "acos", "atan"]))
        -> optional(FloatType), &[], number::math;
    /// A two-operand mathematical operation with a finite result.
    FloatMathPair: "floatMathPair"(FloatType, FloatType, words(&["log", "atan2"]))
        -> optional(FloatType), &[], number::math_pair;
    /// A float rounded to an integer by the indicated rule.
    FloatToIntegral: "floatToIntegral"(FloatType, words(&["floor", "ceil", "round", "truncate"])) -> IntType,
        &[], number::to_integral;
    /// A float rounded to a given number of decimal places.
    FloatRoundTo: "floatRoundTo"(FloatType, IntType) -> optional(FloatType), &[], number::round_to;
    /// A bitwise operation on integers.
    IntBits: "intBits"(IntType, IntType, words(&["and", "or", "xor", "left", "right"])) -> optional(IntType),
        &[], number::bits;
    /// An endpoint of a range as written, if present.
    RangeEndpoint: "rangeEndpoint"(Range, Bool) -> optional(IntType), &[], |args| {
        let range = range(&args[0]);
        let end = if flag(&args[1]) { &range.end } else { &range.start };
        Ok(end.clone().map_or(Value::None, Value::from))
    };
    /// Whether a range includes its end.
    RangeIncludesEnd: "rangeIncludesEnd"(Range) -> Bool, &[], |args| {
        Ok(Value::from(range(&args[0]).inclusive))
    };
    /// A string's UTF-8 form.
    StringToBytes: "stringToBytes"(StringType) -> Bytes, &[], bytes::from_string;
    /// The number of bytes.
    BytesLength: "bytesLength"(Bytes) -> IntType, &[], bytes::len;
    /// The byte at a position, counting from the end if it is negative, if
    /// it is in range.
    BytesAt: "bytesAt"(Bytes, IntType) -> optional(IntType), &[], bytes::at;
    /// The bytes a range slices, as a list's slice takes its items, if it
    /// is in range.
    BytesSlice: "bytesSlice"(Bytes, Range) -> optional(Bytes), &[], bytes::slice;
    /// Two runs of bytes, one after the other.
    BytesJoin: "bytesJoin"(Bytes, Bytes) -> Bytes, &[], bytes::join;
    /// `-1`, `0` or `1`, comparing byte by byte, a prefix first.
    BytesCompare: "bytesCompare"(Bytes, Bytes) -> IntType, &[], bytes::compare;
    /// The bytes, as a list of integers.
    BytesItems: "bytesItems"(Bytes) -> list(IntType), &[], bytes::items;
    /// The bytes a list of integers stands for, or the position of the
    /// first integer that is not from 0 to 255.
    BytesOf: "bytesOf"(list(IntType)) -> RtType::union([Bytes, IntType]), &[0], bytes::of;
    /// The text UTF-8 bytes are, or the position of the first byte that is
    /// not part of a character.
    BytesToText: "bytesToText"(Bytes) -> RtType::union([StringType, IntType]), &[], bytes::to_text;
    /// The bytes in lower-case hex.
    BytesHex: "bytesHex"(Bytes) -> StringType, &[], bytes::hex;
    /// The bytes hex text stands for, if it is hex.
    BytesFromHex: "bytesFromHex"(StringType) -> optional(Bytes), &[], bytes::from_hex;
    /// The bytes in base64, standard and padded, or url-safe and unpadded.
    BytesBase64: "bytesBase64"(Bytes, Bool) -> StringType, &[], bytes::base64;
    /// The bytes base64 text stands for, if it is base64.
    BytesFromBase64: "bytesFromBase64"(StringType) -> optional(Bytes), &[], bytes::from_base64;
    /// The bytes' digest by an algorithm, in lower-case hex.
    BytesHash: "bytesHash"(Bytes, words(&["sha256", "sha512", "blake3", "sha1", "md5"])) -> StringType,
        &[], bytes::hash;
}

/// What a primitive the machine runs itself has in place of a function.
fn by_machine(_: &[Value]) -> Answer {
    unreachable!("the machine runs the list primitives itself")
}

impl Builtin {
    /// Whether the machine runs it itself, since it makes lazy values: the
    /// list primitives.
    pub(crate) fn is_run_by_machine(self) -> bool {
        matches!(
            self,
            Builtin::ListMap
                | Builtin::ListFilter
                | Builtin::ListSkip
                | Builtin::ListTake
                | Builtin::ListChunk
                | Builtin::ListWindows
                | Builtin::ListNext
                | Builtin::ListPulled
        )
    }

    fn primitive(self) -> &'static Primitive {
        &PRIMITIVES[self as usize]
    }

    /// The stable name within this set of primitives.
    pub fn name(self) -> &'static str {
        self.primitive().name
    }

    /// The parameter and result types of this primitive.
    pub fn signature(self) -> (Vec<RtType>, RtType) {
        (self.primitive().signature)()
    }

    pub(crate) fn need(self, index: usize) -> Need {
        if self.primitive().complete.contains(&index) {
            Need::Complete
        } else {
            Need::Look
        }
    }

    pub(crate) fn run(self, arguments: &[Value]) -> Answer {
        (self.primitive().run)(arguments)
    }
}

fn optional(ty: RtType) -> RtType {
    RtType::union([ty, RtType::None])
}

fn words(words: &[&str]) -> RtType {
    RtType::union(words.iter().map(|&word| RtType::Literal(Value::from(word))))
}

fn list(item: RtType) -> RtType {
    RtType::List(Arc::new(item))
}

fn length(count: usize) -> Value {
    Value::from(i64::try_from(count).expect("lengths fit an Int"))
}

fn string(value: &Value) -> &str {
    let Value::String(text) = value.plain_ref() else {
        unreachable!("a string")
    };
    text
}

fn range(value: &Value) -> &crate::Range {
    let Value::Range(range) = value.plain_ref() else {
        unreachable!("a range")
    };
    range
}

fn integer(value: &Value) -> &Int {
    let Value::Int(number) = value.plain_ref() else {
        unreachable!("an integer")
    };
    number
}

fn float(value: &Value) -> f64 {
    let Value::Float(number) = value.plain_ref() else {
        unreachable!("a float")
    };
    number.get()
}

fn finite(value: f64) -> Value {
    Float::new(value).map_or(Value::None, Value::from)
}

fn flag(value: &Value) -> bool {
    let Value::Bool(flag) = value.plain_ref() else {
        unreachable!("a boolean")
    };
    *flag
}
