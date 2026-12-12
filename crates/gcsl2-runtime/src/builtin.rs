//! The primitives and types supplied by the runtime.

mod bytes;
pub(crate) mod document;
mod json;
mod number;
mod regex;
mod text;
mod time;
pub(crate) mod toml;

use std::sync::Arc;

use crate::lazy::Lazy;
use crate::value::List;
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
/// represents itself, with a [`Value`] and an [`RtType`] of its own, or
/// whose values the checker makes.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum BuiltinType {
    /// `Bytes`: [`Value::Bytes`], [`RtType::Bytes`].
    Bytes,
    /// `Property<P>`, a property's declaration as a value: a
    /// [`Value::Extern`] the checker makes, marked as its declaration's
    /// type is, whose identity is the property's key.
    Property,
}

impl BuiltinType {
    /// The type declared under `name`.
    pub fn named(name: &str) -> Option<Self> {
        match name {
            "Bytes" => Some(Self::Bytes),
            "Property" => Some(Self::Property),
            _ => None,
        }
    }

    /// Its runtime type, if the runtime has one of its own for it: a
    /// value of `Property<P>` is tested by its declaration's mark.
    pub fn rt_type(self) -> Option<RtType> {
        match self {
            Self::Bytes => Some(RtType::Bytes),
            Self::Property => None,
        }
    }
}

use RtType::{Any, Bool, Bytes, Float as FloatType, Int as IntType, Range, String as StringType};

primitives! {
    /// JSON data or the location and reason of a syntax error.
    JsonRead: "jsonRead"(StringType) -> RtType::union([
        RtType::Tuple([Any].into()),
        record([("line", IntType), ("column", IntType), ("reason", StringType)]),
    ]), &[], json::read;
    /// JSON text or the path and kind of a value that cannot be written.
    JsonWrite: "jsonWrite"(Any, optional(IntType), Bool) -> RtType::union([
        StringType, record([("path", StringType), ("found", StringType)]),
    ]), &[0], json::write;
    /// TOML data, with offset timestamps carrying the supplied instant type.
    TomlRead: "tomlRead"(StringType, type_arg()) -> RtType::union([
        RtType::Tuple([Any].into()),
        record([("line", IntType), ("column", IntType), ("reason", StringType)]),
    ]), &[], by_machine;
    /// TOML text or the path and kind of a value that cannot be written.
    TomlWrite: "tomlWrite"(Any) -> RtType::union([
        StringType, record([("path", StringType), ("found", StringType)]),
    ]), &[0], toml::write;
    /// Check and convert a decoded document against its target type.
    DataDecode: "dataDecode"(Any, type_arg(), Bool) -> Any, &[0], by_machine;
    /// Read a timestamp with a UTC offset, keeping the fractional second.
    ParseInstant: "parseInstant"(StringType) -> optional(IntType), &[], time::instant::read;
    /// A UTC timestamp for an exact number of nanoseconds since the epoch.
    ShowInstant: "showInstant"(IntType) -> StringType, &[], time::instant::display;
    /// A number of nanoseconds scaled once, rounding to the nearest nanosecond.
    ScaleNanos: "scaleNanos"(IntType, RtType::union([IntType, FloatType]), Bool) -> IntType,
        &[], time::scale;
    /// A duration written as a sequence of quantities with units.
    ParseDuration: "parseDuration"(StringType) -> optional(IntType), &[], time::parse_duration;
    /// The canonical text of a signed count of nanoseconds.
    ShowDuration: "showDuration"(IntType) -> StringType, &[], time::show_duration;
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
    /// A pattern diagnostic, or none for a well-formed pattern.
    RegexError: "regexError"(StringType) -> optional(StringType), &[], regex::error;
    /// Text quoted for interpolation in a regex.
    RegexEscape: "regexEscape"(StringType) -> StringType, &[], regex::escape;
    /// Whether a pattern matches all, part or one edge of the text.
    RegexTest: "regexTest"(StringType, StringType, words(&["whole", "part", "start", "end"])) -> Bool,
        &[], regex::test;
    /// The first or last match's position in code points.
    RegexIndex: "regexIndex"(StringType, StringType, Bool) -> optional(IntType), &[], regex::index;
    /// A match at one edge removed if present.
    RegexRemove: "regexRemove"(StringType, StringType, Bool) -> StringType, &[], regex::remove;
    /// The next match, its code point positions and continuation.
    RegexNext: "regexNext"(StringType, StringType, IntType, IntType) -> optional(record([
        ("matched", StringType), ("fromByte", IntType), ("toByte", IntType),
        ("first", IntType), ("past", IntType), ("names", list(optional(StringType))),
        ("captures", list(optional(StringType))),
    ])), &[], regex::next;
    /// A replacement template applied to successive matches.
    RegexReplace: "regexReplace"(StringType, StringType, StringType, optional(IntType)) -> StringType,
        &[], regex::replace;
    /// Splice the strings produced by a callback into the matched spans.
    RegexSplice: "regexSplice"(StringType, list(record([
        ("start", IntType), ("end", IntType), ("text", StringType)
    ]))) -> StringType,
        &[1], regex::splice;
    /// Split on a pattern, optionally limiting the number of pieces.
    RegexSplit: "regexSplit"(StringType, StringType, optional(IntType)) -> list(StringType),
        &[], regex::split;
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
    /// The number of an object's fields.
    ObjectLength: "objectLength"(object()) -> IntType, &[], |args| {
        Ok(length(fields_of(&args[0]).fields().len()))
    };
    /// An object's keys, in the order of its fields.
    ObjectKeys: "objectKeys"(object()) -> list(Any), &[], |args| {
        let object = fields_of(&args[0]);
        let keys = object.shape().fields().iter().map(|field| Lazy::done(field.key.to_value()));
        Ok(Value::List(List::new(keys.collect::<Vec<_>>())))
    };
    /// An object's values, in the order of its fields, none computed, each
    /// function in it bound to the object, as a read binds it.
    ObjectValues: "objectValues"(object()) -> list(Any), &[], by_machine;
    /// An object's keys, each with its value, as `objectValues` gives it.
    ObjectEntries: "objectEntries"(object()) -> list(RtType::Tuple([Any, Any].into())), &[],
        by_machine;
    /// The object, each function in it bound to it, as a read binds it, so
    /// that a loop over it gives what a read does.
    ObjectBound: "objectBound"(object()) -> object(), &[], by_machine;
    /// The fields of the first object whose keys the second has, in the
    /// first's order, each bound as `objectBound` binds it: an object's
    /// `pick`, which finds each key through the larger object's index.
    ObjectPicked: "objectPicked"(object(), object()) -> object(), &[], by_machine;
    /// Whether an object has a field with the key, as `in` looks for one:
    /// the checker makes it a `Contains`, whose key follows `Equatable`.
    ObjectHas: "objectHas"(object(), Any) -> Bool, &[], made_by_checker;
    /// The field with the key, or `none`: the checker makes it a `Lookup`,
    /// whose key follows `Equatable`.
    ObjectGet: "objectGet"(object(), Any) -> Any, &[], made_by_checker;
    /// An object of a list of `[key, value]` pairs, which throws
    /// `Error::DuplicateKey` for a key twice: the checker makes it a
    /// `Gather`.
    ObjectFromPairs: "objectFromPairs"(list(Any)) -> object(), &[], made_by_checker;
    /// An object of a list of `[key, value]` pairs, a later pair replacing
    /// an earlier one with the same key: the checker makes it a `Gather`.
    ObjectReplacing: "objectReplacing"(list(Any)) -> object(), &[], made_by_checker;
    /// An object of a list of `[key, item]` pairs, each key holding the
    /// list of its items: the checker makes it a `Gather`.
    ObjectGroup: "objectGroup"(list(Any)) -> object(), &[], made_by_checker;
    /// An object of a call of the function for each field's value, each
    /// made when it is needed: an object's `mapValues`.
    ObjectMapValues: "mapValues"(object(), RtType::AnyCallable) -> object(), &[], by_machine;
    /// Whether a value is an object without a mark: one `mergeDeep` merges
    /// into.
    IsPlainObject: "isPlainObject"(Any) -> Bool, &[], |args| {
        Ok(Value::Bool(matches!(args[0], Value::Object(_))))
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
    /// Whether a value, computed in full, can be a key of an object: one
    /// that holds no range, callable or type. `unique` keeps those that can
    /// in objects, and compares the rest with `==`.
    IsKey: "isKey"(Any) -> Bool, &[0], |args| {
        Ok(Value::Bool(crate::key::can_be_key(&args[0])))
    };
    /// Whether one of a list of objects, the keys `unique` has kept, has
    /// the key of an object of one field, as `in` finds a key. Each is
    /// `Any`, so that no object is converted to be given or taken, and
    /// neither is computed in full, which would go through every key kept:
    /// the list is one `keysWith` made, whose objects are computed.
    KeysHave: "keysHave"(Any, Any) -> Bool, &[], keys_have;
    /// A list of objects, the keys `unique` has kept, with the key of an
    /// object of one field kept too, or none for a duplicate.
    KeysWith: "keysWith"(Any, Any) -> Any, &[], keys_with;
    /// The identity of an argument left uncomputed.
    InspectIdentity: "identity"(Any) -> StringType, &[], by_machine;
    /// Compare complete contents independently of Equatable.
    InspectIdentical: "identical"(Any, Any) -> Bool, &[0, 1], by_machine;
    /// The debug form without the type's Debug implementation.
    InspectRaw: "raw"(Any) -> StringType, &[0], |args| Ok(Value::from(args[0].to_string()));
    /// The actual callable's ordering, even after widening.
    InspectOrdered: "isOrdered"(RtType::AnyCallable) -> Bool, &[], by_machine;
    /// Whether the callable is known to need no host.
    InspectPure: "isPure"(RtType::AnyCallable) -> Bool, &[], by_machine;
    /// Where a function was declared.
    InspectDefinition: "definition"(RtType::AnyCallable) -> optional(record([
        ("kind", StringType), ("name", StringType), ("directory", StringType),
        ("file", StringType), ("line", IntType),
    ])), &[], by_machine;
    /// The parameters a callable takes.
    InspectParameters: "parameters"(RtType::AnyCallable) -> list(record([
        ("name", StringType), ("type", type_arg()), ("hasDefault", Bool),
    ])), &[], by_machine;
    /// The named arguments fixed in a kind's thunk.
    InspectArgs: "args"(RtType::AnyCallable) -> RtType::StringMap(Arc::new(Any)), &[], by_machine;
    /// The errors a call can throw.
    InspectThrows: "throws"(RtType::AnyCallable) -> type_arg(), &[], by_machine;
    /// A thunk's value together with its source and the operands it used.
    InspectExplain: "explain"(RtType::AnyCallable) -> record([
        ("value", Any), ("text", StringType),
        ("parts", list(record([("text", StringType), ("value", Any)]))),
    ]), &[], by_machine;
    /// A property's declaration determines the result type.
    InspectProperty: "property"(RtType::AnyCallable, Any) -> Any, &[], by_machine;
    /// A type's declared name.
    InspectName: "name"(type_arg()) -> optional(StringType), &[], by_machine;
    /// The named fields of an object type.
    InspectFields: "fields"(type_arg()) -> optional(RtType::StringMap(Arc::new(type_arg()))), &[], by_machine;
    /// Explicitly declared members of an enumeration.
    InspectMembers: "members"(type_arg()) -> list(type_arg()), &[], by_machine;
    /// The type under a distinct type or enum member.
    InspectPayload: "payload"(type_arg()) -> optional(type_arg()), &[], by_machine;
    /// Whether a trait implementation applies to a type.
    InspectImplements: "implements"(type_arg(), type_arg()) -> Bool, &[], by_machine;
    /// A range with the given step, or none for zero.
    RangeStep: "rangeStep"(Range, IntType) -> optional(Range), &[], |args| {
        Ok(range(&args[0]).clone().stepped(integer(&args[1]).clone()).unwrap_or(Value::None))
    };
    /// The signed step of a range.
    RangeStride: "rangeStride"(Range) -> IntType, &[], |args| {
        Ok(Value::Int(args[0].range_parts().expect("a range").1.clone()))
    };
    /// The number of items, without iterating.
    RangeLength: "rangeLength"(Range) -> IntType, &[], |args| {
        Ok(Value::Int(Int::from_big(args[0].clone().into_range().count()?)?))
    };
    /// The item at a position counted from either end.
    RangeGet: "rangeGet"(Range, IntType) -> optional(IntType), &[], |args| {
        Ok(args[0].clone().into_range().get(integer(&args[1]))?.map_or(Value::None, Value::Int))
    };
    /// Membership by bounds and divisibility.
    RangeContains: "rangeContains"(Range, IntType) -> Bool, &[], |args| {
        Ok(Value::Bool(args[0].clone().into_range().contains(integer(&args[1]))?))
    };
    /// One step of a range used as an iterator.
    RangeNext: "rangeNext"(Range) -> optional(RtType::Tuple([IntType, Range].into())), &[], |args| {
        let mut range = args[0].clone().into_range();
        range.ends()?;
        Ok(match range.pop() {
            None => Value::None,
            Some(first) => Value::List(List::pair(Lazy::done(Value::Int(first)), Lazy::done(range.into_value()))),
        })
    };
}

/// The levels that [`keys_with`] kept, or the initial empty list.
fn levels_of(value: &Value) -> &[Lazy] {
    let Value::List(list) = value.plain_ref() else {
        unreachable!("a list")
    };
    list.finished().unwrap_or_else(|| list.known())
}

fn level_object(level: &Lazy) -> &crate::value::Object {
    fields_of(level.computed().expect("keysWith makes computed levels"))
}

fn already_kept(levels: &[Lazy], single: &crate::value::Object) -> bool {
    single.shape().fields().first().is_some_and(|field| {
        levels
            .iter()
            .any(|slot| level_object(slot).shape().position(&field.key).is_some())
    })
}

/// Whether one of the objects of `args[0]` has the key of `args[1]`, an
/// object of one field. The key was made, and its encoding found, when
/// that object was, so it follows `Equatable` as an object's keys do.
fn keys_have(args: &[Value]) -> Answer {
    Ok(Value::Bool(already_kept(
        levels_of(&args[0]),
        fields_of(&args[1]),
    )))
}

/// `args[0]`, objects each at least twice the size of the one before, with
/// `args[1]`, an object of one field, added unless its key was already
/// kept. Add as a binary counter adds one, merging with each leading
/// object of the same size. Each key is copied about log2 n times for
/// n keys, and is in one of about log2 n objects, each of which finds a
/// key through its index. The objects not merged keep the lazy values that
/// held them, since making a lazy value of an object looks at each field.
fn keys_with(args: &[Value]) -> Answer {
    let levels = levels_of(&args[0]);
    let single = fields_of(&args[1]);
    if already_kept(levels, single) {
        return Ok(Value::None);
    }
    // Find the full carry before copying. The oldest keys come first
    // in the new level, as if we had built each intermediate level.
    let mut width = single.fields().len();
    let mut merged = 0;
    for next in levels {
        if level_object(next).fields().len() != width {
            break;
        }
        width *= 2;
        merged += 1;
    }
    let level = if merged == 0 {
        single.clone()
    } else {
        let mut shape = Vec::with_capacity(width);
        let mut fields = Vec::with_capacity(width);
        for part in levels[..merged]
            .iter()
            .rev()
            .map(level_object)
            .chain([single])
        {
            shape.extend_from_slice(part.shape().fields());
            fields.extend_from_slice(part.fields());
        }
        crate::value::Object::new(
            Arc::new(crate::value::Shape::new(shape)),
            fields.into_boxed_slice(),
        )
    };
    let kept = std::iter::once(Lazy::done(Value::Object(level)))
        .chain(levels[merged..].iter().cloned())
        .collect::<Vec<_>>();
    Ok(Value::List(List::new(kept)))
}

/// What a primitive the checker makes into a node of its own has in place
/// of a function.
fn made_by_checker(_: &[Value]) -> Answer {
    unreachable!("the checker makes a node of its own for this primitive")
}

/// Every object: `{ [Any]: Any }`.
fn object() -> RtType {
    RtType::Object(Arc::new(crate::types::RtObject {
        fields: Vec::new(),
        rests: vec![(Any, Any)],
    }))
}

/// The object a value is, through any marks.
fn fields_of(value: &Value) -> &crate::value::Object {
    let Value::Object(object) = value.plain_ref() else {
        unreachable!("an object")
    };
    object
}

/// What a primitive the machine runs itself has in place of a function.
fn by_machine(_: &[Value]) -> Answer {
    unreachable!("the machine runs this primitive itself")
}

impl Builtin {
    /// Whether the primitive takes one callable of any signature and
    /// inspects it without calling it.
    pub fn inspects_callable(self) -> bool {
        matches!(
            self,
            Self::InspectPure
                | Self::InspectOrdered
                | Self::InspectDefinition
                | Self::InspectParameters
                | Self::InspectArgs
                | Self::InspectThrows
        )
    }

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
                | Builtin::ObjectMapValues
                | Builtin::ObjectValues
                | Builtin::ObjectEntries
                | Builtin::ObjectBound
                | Builtin::ObjectPicked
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
        if self == Self::InspectIdentity {
            Need::Lazy
        } else if self.primitive().complete.contains(&index) {
            Need::Complete
        } else {
            Need::Look
        }
    }

    pub(crate) fn run(self, arguments: &[Value]) -> Answer {
        (self.primitive().run)(arguments)
    }
}

fn record<const N: usize>(fields: [(&str, RtType); N]) -> RtType {
    RtType::Object(Arc::new(crate::types::RtObject {
        fields: fields
            .into_iter()
            .map(|(name, ty)| (name.into(), name.into(), ty))
            .collect(),
        rests: Vec::new(),
    }))
}

fn type_arg() -> RtType {
    RtType::Type(Arc::new(Any))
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
    value.range_parts().expect("a range").0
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
