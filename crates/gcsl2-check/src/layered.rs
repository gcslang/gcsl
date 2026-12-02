//! Tables a computation reads from what a program declares, and changes
//! only for itself.
//!
//! What a program declares is made once and then shared, read-only,
//! between the computations that check it, on any thread: see
//! [`Declared`](crate::Declared). A computation still changes what it
//! reads as it checks: a definition's binding gets its type when the
//! definition is checked, and a block declares bindings, definitions and
//! types of its own. So each such table is in two layers: the program's,
//! shared, below, and the computation's own above, which holds what it
//! adds and its own copy of each entry of the program's it changes. Code
//! reads and writes a table as one, and nothing a computation does is seen
//! by another.
//!
//! A computation that no other shares the program with, as a run that
//! declares its program and checks it at once, makes every entry its own
//! (`make_owned`), so that it pays for no second layer: it reads and
//! changes each entry where it is, with no look at another layer and no
//! atomic look at whether the program is shared.

use std::collections::{BTreeMap, HashMap};
use std::hash::{BuildHasherDefault, Hash, Hasher};
use std::ops::{Deref, DerefMut, Index, IndexMut};
use std::sync::Arc;

/// What the program declares that no computation changes once it is
/// declared, as every `impl`: shared, and read as it is. A computation
/// that changed it would change a copy of its own.
#[derive(Default, Debug)]
pub(crate) struct Fixed<T>(Arc<T>);

impl<T> Fixed<T> {
    pub(crate) fn new(value: T) -> Self {
        Self(Arc::new(value))
    }

    /// The same value, to share with another computation.
    pub(crate) fn share(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<T> Deref for Fixed<T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.0
    }
}

impl<T: Clone> DerefMut for Fixed<T> {
    fn deref_mut(&mut self) -> &mut T {
        debug_assert!(
            Arc::get_mut(&mut self.0).is_some(),
            "what is fixed is changed only while it is declared, before it is shared"
        );
        Arc::make_mut(&mut self.0)
    }
}

/// Hashes a number by multiplying it by a large odd constant, which
/// spreads it over every bit, as a hash table needs: for the entries of a
/// [`Table`] a computation has changed, which are looked up on every read.
#[derive(Default)]
pub(crate) struct NumberHasher(u64);

impl Hasher for NumberHasher {
    fn finish(&self) -> u64 {
        self.0.wrapping_mul(0x9e37_79b9_7f4a_7c15)
    }

    fn write(&mut self, bytes: &[u8]) {
        for byte in bytes {
            self.0 = (self.0 << 8) | u64::from(*byte);
        }
    }

    fn write_usize(&mut self, number: usize) {
        self.0 = number as u64;
    }
}

/// A list of entries numbered from zero: the program's, then the
/// computation's own.
#[derive(Clone)]
pub(crate) struct Table<T> {
    /// The program's entries.
    base: Arc<Vec<T>>,
    /// How many there are, kept here so that finding an entry reads
    /// nothing else first.
    base_len: usize,
    /// The program's entries this computation has changed, by number.
    changed: HashMap<usize, T, BuildHasherDefault<NumberHasher>>,
    /// The entries this computation added, numbered after the program's.
    own: Vec<T>,
}

impl<T> Default for Table<T> {
    fn default() -> Self {
        Self::over(Arc::new(Vec::new()))
    }
}

impl<T> Table<T> {
    /// A table of `base`'s entries, which this one changes only for
    /// itself.
    pub(crate) fn over(base: Arc<Vec<T>>) -> Self {
        Self {
            base_len: base.len(),
            base,
            changed: HashMap::default(),
            own: Vec::new(),
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.base_len + self.own.len()
    }

    pub(crate) fn push(&mut self, entry: T) {
        self.own.push(entry);
    }

    /// Forgets the entries from number `len` on, which this computation
    /// added.
    ///
    /// # Panics
    ///
    /// If that would forget one of the program's.
    pub(crate) fn truncate(&mut self, len: usize) {
        let own = len
            .checked_sub(self.base_len)
            .expect("a computation forgets only what it added");
        self.own.truncate(own);
    }

    /// The entries from number `start` on, which this computation added,
    /// with their numbers.
    ///
    /// # Panics
    ///
    /// If `start` is one of the program's.
    pub(crate) fn added_from(&self, start: usize) -> impl Iterator<Item = (usize, &T)> {
        let own = start
            .checked_sub(self.base_len)
            .expect("a computation forgets only what it added");
        self.own
            .iter()
            .enumerate()
            .skip(own)
            .map(|(index, entry)| (self.base_len + index, entry))
    }
}

impl<T: Clone> Table<T> {
    /// Entry `index`, to change, if there is one.
    pub(crate) fn get_mut(&mut self, index: usize) -> Option<&mut T> {
        (index < self.len()).then(|| &mut self[index])
    }

    /// The program's entries this computation changed, with their numbers,
    /// as it changed them.
    pub(crate) fn changed(&self) -> impl Iterator<Item = (usize, &T)> {
        self.changed.iter().map(|(index, entry)| (*index, entry))
    }

    /// Makes every entry this computation's own, once no other shares the
    /// program's: so that a computation that has the program to itself
    /// pays for no second layer, and changes each entry where it is.
    pub(crate) fn make_owned(&mut self) {
        let base = std::mem::take(&mut self.base);
        self.base_len = 0;
        let mut entries = Arc::unwrap_or_clone(base);
        for (index, entry) in self.changed.drain() {
            entries[index] = entry;
        }
        entries.append(&mut self.own);
        self.own = entries;
    }

    /// Every entry, the program's as this computation changed them, in
    /// order: to share as the program's, below another computation.
    pub(crate) fn into_shared(mut self) -> Arc<Vec<T>> {
        if self.base.is_empty() {
            return Arc::new(self.own);
        }
        let mut entries = Arc::unwrap_or_clone(self.base);
        for (index, entry) in self.changed.drain() {
            entries[index] = entry;
        }
        entries.append(&mut self.own);
        Arc::new(entries)
    }
}

impl<T> Index<usize> for Table<T> {
    type Output = T;

    fn index(&self, index: usize) -> &T {
        match index.checked_sub(self.base_len) {
            Some(own) => &self.own[own],
            None if self.changed.is_empty() => &self.base[index],
            None => self.changed.get(&index).unwrap_or(&self.base[index]),
        }
    }
}

impl<T: Clone> IndexMut<usize> for Table<T> {
    /// Entry `index`, to change. One of the program's is copied for this
    /// computation first.
    fn index_mut(&mut self, index: usize) -> &mut T {
        let Some(own) = index.checked_sub(self.base_len) else {
            let base = &self.base;
            return self
                .changed
                .entry(index)
                .or_insert_with(|| base[index].clone());
        };
        &mut self.own[own]
    }
}

/// A map: the program's entries, below the computation's own.
#[derive(Clone)]
pub(crate) struct Layered<K, V> {
    /// The program's entries, unless this computation has them to itself,
    /// when they are its own.
    base: Option<Arc<HashMap<K, V>>>,
    own: HashMap<K, V>,
}

impl<K, V> Default for Layered<K, V> {
    fn default() -> Self {
        Self {
            base: None,
            own: HashMap::new(),
        }
    }
}

impl<K: Eq + Hash, V> Layered<K, V> {
    /// A map of `base`'s entries, which this one changes only for itself.
    pub(crate) fn over(base: Arc<HashMap<K, V>>) -> Self {
        Self {
            base: Some(base),
            own: HashMap::new(),
        }
    }

    pub(crate) fn get(&self, key: &K) -> Option<&V> {
        match &self.base {
            None => self.own.get(key),
            Some(base) if self.own.is_empty() => base.get(key),
            Some(base) => self.own.get(key).or_else(|| base.get(key)),
        }
    }

    /// Adds `value` as `key`'s, for this computation, and gives the value
    /// it had in this computation's own layer.
    pub(crate) fn insert(&mut self, key: K, value: V) -> Option<V> {
        self.own.insert(key, value)
    }

    /// Keeps only the entries this computation added that `keep` takes,
    /// which must take every one of the program's.
    pub(crate) fn retain_own(&mut self, keep: impl FnMut(&K, &mut V) -> bool) {
        self.own.retain(keep);
    }

    /// Forgets `key`'s entry, which this computation added.
    pub(crate) fn forget(&mut self, key: &K) {
        debug_assert!(
            self.base
                .as_ref()
                .is_none_or(|base| !base.contains_key(key)),
            "a computation forgets only what it added"
        );
        self.own.remove(key);
    }
}

impl<K: Eq + Hash + Clone, V: Clone> Layered<K, V> {
    /// `key`'s value, to change, if it has one: the program's is copied
    /// into this computation's own layer first.
    pub(crate) fn get_mut(&mut self, key: &K) -> Option<&mut V> {
        if let Some(base) = &self.base
            && !self.own.contains_key(key)
        {
            let value = base.get(key)?.clone();
            self.own.insert(key.clone(), value);
        }
        self.own.get_mut(key)
    }

    /// Makes every entry this computation's own, as
    /// [`Table::make_owned`] does.
    pub(crate) fn make_owned(&mut self) {
        if let Some(base) = self.base.take() {
            let mut entries = Arc::unwrap_or_clone(base);
            entries.extend(std::mem::take(&mut self.own));
            self.own = entries;
        }
    }

    /// Every entry, the program's as this computation changed them: to
    /// share as the program's, below another computation.
    pub(crate) fn into_shared(mut self) -> Arc<HashMap<K, V>> {
        self.make_owned();
        Arc::new(self.own)
    }
}

impl<K: Eq + Hash, V> Index<&K> for Layered<K, V> {
    type Output = V;

    fn index(&self, key: &K) -> &V {
        self.get(key).expect("the key is in the map")
    }
}

/// An ordered map: the program's entries, all before any of the
/// computation's own.
#[derive(Clone)]
pub(crate) struct LayeredOrdered<K, V> {
    /// The program's entries, unless this computation has them to itself,
    /// when they are its own.
    base: Option<Arc<BTreeMap<K, V>>>,
    own: BTreeMap<K, V>,
}

impl<K, V> Default for LayeredOrdered<K, V> {
    fn default() -> Self {
        Self {
            base: None,
            own: BTreeMap::new(),
        }
    }
}

impl<K: Ord + Clone, V: Clone> LayeredOrdered<K, V> {
    /// A map of `base`'s entries, which this one adds to only for itself,
    /// with keys after all of `base`'s.
    pub(crate) fn over(base: Arc<BTreeMap<K, V>>) -> Self {
        Self {
            base: Some(base),
            own: BTreeMap::new(),
        }
    }

    pub(crate) fn get(&self, key: &K) -> Option<&V> {
        match &self.base {
            None => self.own.get(key),
            Some(base) if self.own.is_empty() => base.get(key),
            Some(base) => self.own.get(key).or_else(|| base.get(key)),
        }
    }

    pub(crate) fn contains_key(&self, key: &K) -> bool {
        self.own.contains_key(key)
            || self
                .base
                .as_ref()
                .is_some_and(|base| base.contains_key(key))
    }

    /// Adds `value` as `key`'s, which must come after every key of the
    /// program's.
    pub(crate) fn insert(&mut self, key: K, value: V) {
        debug_assert!(
            self.base
                .as_ref()
                .is_none_or(|base| base.last_key_value().is_none_or(|(last, _)| *last < key)),
            "a computation adds keys after the program's"
        );
        self.own.insert(key, value);
    }

    /// Forgets the entries this computation added from `key` on.
    pub(crate) fn forget_from(&mut self, key: &K) {
        self.own.split_off(key);
    }

    /// Makes every entry this computation's own, as
    /// [`Table::make_owned`] does.
    pub(crate) fn make_owned(&mut self) {
        if let Some(base) = self.base.take() {
            let mut entries = Arc::unwrap_or_clone(base);
            entries.append(&mut self.own);
            self.own = entries;
        }
    }

    /// Every entry: to share as the program's, below another computation.
    pub(crate) fn into_shared(mut self) -> Arc<BTreeMap<K, V>> {
        self.make_owned();
        Arc::new(self.own)
    }
}
