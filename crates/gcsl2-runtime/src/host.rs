//! Values a host makes: the data behind an `extern type`.
//!
//! A host declares a handle type in GCSL, `extern type Vm`, and only it
//! makes values of it. Such a value is the host's data, shared and never
//! changed, with the mark of its declaration. The language compares two
//! by their type and by the identity the host gives each, as a value and
//! as a key, and shows one in the debug form the host gives. See
//! `docs/design/effects-and-requests.md`, "Values from the host".

use std::fmt;
use std::sync::Arc;

use crate::value::Mark;

/// The data a host keeps in a value of one of its `extern type`s.
///
/// It must be safe to share between threads, and must never change, since
/// values never do.
pub trait HostData: Send + Sync + std::any::Any {
    /// Which thing it is. Two values the host regards as the same thing
    /// must give the same identity, in every process: the language treats
    /// them as equal, and as one key.
    fn identity(&self) -> Identity;

    /// How it is shown in a value's debug form.
    fn debug(&self) -> String;
}

/// What identifies a thing: two things with the same identity are the
/// same.
///
/// It is bytes: those a host gives for its data, or a stable fingerprint
/// of checked code or a value in a graph.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Identity {
    bytes: Arc<[u8]>,
    portable: bool,
}

impl Identity {
    /// The identity these bytes stand for, which is as portable as the
    /// host that gives them makes it.
    pub fn from_bytes(bytes: &[u8]) -> Self {
        Self {
            bytes: bytes.into(),
            portable: true,
        }
    }

    /// The identity a fingerprint of code or a value stands for.
    pub(crate) fn of_hash(hash: &crate::identity::Hash) -> Self {
        Self {
            bytes: hash.as_slice().into(),
            portable: !crate::identity::is_local(hash),
        }
    }

    /// The bytes it stands for.
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Whether another load of the same program, in this process or
    /// another, gives the same identity to the same value, so that a host
    /// can keep it between runs. An identity that is not portable is never
    /// equal to one another load gives: it is of a value made by ordered
    /// code, or by code that calls an operation a host answers, which
    /// another load can answer differently. An identity made again from
    /// its bytes, as one kept between runs is, is portable, so it is never
    /// equal to a local one.
    pub fn is_portable(&self) -> bool {
        self.portable
    }
}

/// A value of an `extern type`: the host's data, with the mark of its
/// declaration.
///
/// It is one pointer, so that it does not make every [`Value`] larger:
/// every lazy value holds one.
///
/// [`Value`]: crate::Value
#[derive(Clone)]
pub struct ExternValue(Arc<ExternData>);

struct ExternData {
    /// Which type it is of.
    mark: Mark,
    /// The identity the data gave, asked for once, when the value was made.
    identity: Identity,
    data: Arc<dyn HostData>,
}

impl ExternValue {
    /// A value of the `extern type` that `mark` names, holding `data`,
    /// made by the crates of GCSL that check what they make. Not for
    /// hosts: use `Program::wrap`, which checks that the Rust type is the
    /// one bound to the declaration.
    #[doc(hidden)]
    pub fn new_checked_elsewhere(mark: Mark, data: Arc<dyn HostData>) -> Self {
        let identity = data.identity();
        Self(Arc::new(ExternData {
            mark,
            identity,
            data,
        }))
    }

    /// The mark of the type it is of.
    pub fn mark(&self) -> &Mark {
        &self.0.mark
    }

    /// Which thing it is, as its data said when it was made.
    pub fn identity(&self) -> &Identity {
        &self.0.identity
    }

    /// The host's data.
    pub fn data(&self) -> &Arc<dyn HostData> {
        &self.0.data
    }

    /// Whether two values are the same thing: of the same type, with the
    /// same identity.
    pub fn same(&self, other: &ExternValue) -> bool {
        self.mark().id == other.mark().id && self.identity() == other.identity()
    }
}

impl fmt::Debug for ExternValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ExternValue")
            .field("mark", self.mark())
            .field("identity", self.identity())
            .field("data", &self.data().debug())
            .finish()
    }
}

/// A property's declaration as a value, as `timeout` is where `property
/// timeout(seconds: Int)` is declared: a value of `Property<P>`, which the
/// checker makes. Its identity is its key, the name of the module that
/// declares it and its own, as `lib:timeout`, so the values of one
/// declaration are equal wherever they are made.
#[derive(Debug)]
pub struct PropertyData {
    key: Arc<str>,
    repeated: bool,
    place: Option<gcsl2_diagnostics::Span>,
}

impl PropertyData {
    /// The declaration whose key is `key`.
    pub fn new(key: Arc<str>) -> Self {
        Self {
            key,
            repeated: false,
            place: None,
        }
    }

    /// A source declaration. Two local declarations can have the same
    /// public key but give differently typed records.
    pub fn declaration(key: Arc<str>, repeated: bool, place: gcsl2_diagnostics::Span) -> Self {
        Self {
            key,
            repeated,
            place: Some(place),
        }
    }

    pub(crate) fn place(&self) -> Option<gcsl2_diagnostics::Span> {
        self.place
    }

    pub(crate) fn repeated(&self) -> bool {
        self.repeated
    }

    /// Its key, as `lib:timeout`.
    pub fn key(&self) -> &Arc<str> {
        &self.key
    }
}

impl HostData for PropertyData {
    fn identity(&self) -> Identity {
        Identity::from_bytes(self.key.as_bytes())
    }

    fn debug(&self) -> String {
        format!("<property {}>", self.key)
    }
}
