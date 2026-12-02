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
pub trait HostData: Send + Sync + 'static {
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
/// For now it is the bytes a host gives. How the language's own values
/// and code are identified, by a stable hash of how they are made, is
/// built later in this stage (step 11 of the plan), and may change this
/// type; until then nothing but a host's data has an identity.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Identity(Arc<[u8]>);

impl Identity {
    /// The identity these bytes stand for.
    pub fn from_bytes(bytes: &[u8]) -> Self {
        Self(bytes.into())
    }

    /// The bytes it stands for.
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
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
    /// A value of the `extern type` that `mark` names, holding `data`.
    pub fn new(mark: Mark, data: Arc<dyn HostData>) -> Self {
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
