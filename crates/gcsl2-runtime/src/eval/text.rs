//! Build strings and translate scalar positions to UTF-8 byte offsets.
//! Copy only the result, so a small slice never keeps the source alive.

use std::sync::Arc;

use super::{ErrorKind, EvalError, Machine, NodeId, NodeKind, SlotRef, Span, Value};
use crate::lazy::{Lazy, WeakLazy};

/// Check the requested length and reserve once. This covers construction
/// of the buffer, not a later allocation to share it as an `Arc<str>`.
pub(super) fn buffer(bytes: Option<usize>, span: Span) -> Result<String, EvalError> {
    let failed = || EvalError::new(ErrorKind::string_too_large(), span);
    let mut text = String::new();
    text.try_reserve_exact(bytes.ok_or_else(failed)?)
        .map_err(|_| failed())?;
    Ok(text)
}

const MIN_BYTES: usize = 1024;

#[derive(Default)]
pub(super) struct Cache {
    cursor: Cursor,
    length: Length,
}

/// The start of the previous slice, a useful place to start finding the
/// next one in a loop. Keep just one per running machine. A weak reference
/// to the cell lets both the value and its backing string go, whereas even
/// a weak reference to the string would keep its allocation.
#[derive(Default)]
pub(super) struct Cursor {
    owner: Option<WeakLazy>,
    pub(super) len: usize,
    scalar: usize,
    byte: usize,
}

/// The prelude passes a fresh receiver to `stringLength` on every
/// iteration. After a miss, look for a shared capture on the next
/// iteration. Measuring another string must not evict a slice cursor.
#[derive(Default)]
enum Length {
    #[default]
    Empty,
    Looking(usize),
    Found(WeakLazy, Option<usize>),
}

impl Cache {
    /// The byte length is only a filter. Recount the first time we
    /// see a candidate and check its allocation on every reuse.
    pub(super) fn observe(&mut self, slot: SlotRef, input: &Lazy) {
        if let Length::Looking(bytes) = self.length
            && slot.up != 0
            && let Some(Value::String(text)) = input.computed()
            && text.len() == bytes
        {
            self.length = Length::Found(input.downgrade(), None);
        }
    }

    pub(super) fn measure(&mut self, text: &Arc<str>) -> usize {
        if text.len() < MIN_BYTES {
            return text.chars().count();
        }
        if self.cursor.matches(text) {
            return self.cursor.len;
        }
        if let Length::Found(owner, length) = &mut self.length
            && same(owner, text)
        {
            return *length.get_or_insert_with(|| text.chars().count());
        }
        self.length = Length::Looking(text.len());
        text.chars().count()
    }

    /// Keep hints through repeated reads in one expression. When a
    /// slot finishes, even a weak reference could prevent its recipe
    /// from releasing a private input buffer.
    pub(super) fn release_private(&mut self) {
        if self
            .cursor
            .owner
            .as_ref()
            .is_some_and(|owner| !owner.shared())
        {
            self.cursor.owner = None;
        }
        if let Length::Found(owner, _) = &self.length
            && !owner.shared()
        {
            self.length = Length::Empty;
        }
    }
}

impl Machine<'_> {
    pub(super) fn text_cursor(&mut self, source: NodeId, text: &Arc<str>) -> &mut Cursor {
        // Looking up a slot costs more than counting a small string.
        let owner = if text.len() < MIN_BYTES {
            None
        } else {
            if self.text.cursor.matches(text) {
                return &mut self.text.cursor;
            }
            match self.code().node(source).kind {
                NodeKind::Load(slot) => Some(self.env().slot(self.program, slot).downgrade()),
                NodeKind::Global(global) => {
                    let global = self.program.linked(self.env().fragment, global);
                    Some(self.graph.global(global).downgrade())
                }
                _ => None,
            }
        };
        let cursor = &mut self.text.cursor;
        *cursor = Cursor {
            owner,
            len: text.chars().count(),
            ..Cursor::default()
        };
        debug_assert!(cursor.owner.is_none() || cursor.matches(text));
        cursor
    }
}

impl Cursor {
    fn matches(&self, text: &Arc<str>) -> bool {
        self.owner.as_ref().is_some_and(|owner| same(owner, text))
    }

    pub(super) fn slice(&mut self, text: Arc<str>, from: usize, to: usize) -> Arc<str> {
        if from == 0 && to == self.len {
            return text;
        }
        Arc::from(self.window(&text, from, to))
    }

    pub(super) fn window<'a>(&mut self, text: &'a str, from: usize, to: usize) -> &'a str {
        self.byte = if from >= self.scalar {
            let tail = &text[self.byte..];
            self.byte + boundary(tail, self.len - self.scalar, from - self.scalar)
        } else {
            boundary(&text[..self.byte], self.scalar, from)
        };
        self.scalar = from;
        let rest = &text[self.byte..];
        let end = boundary(rest, self.len - from, to - from);
        &rest[..end]
    }
}

fn same(owner: &WeakLazy, text: &Arc<str>) -> bool {
    // The cell is set once. Compare the allocations while both are
    // live so reuse of a previous string's address cannot match.
    owner.upgrade().is_some_and(|owner| {
        matches!(
            owner.computed().map(Value::plain_ref),
            Some(Value::String(s)) if Arc::ptr_eq(s, text)
        )
    })
}

fn boundary(text: &str, len: usize, at: usize) -> usize {
    if text.len() == len || at == 0 {
        return at;
    }
    let back = len - at;
    let mut chars = text.chars();
    if back == 0 {
        text.len()
    } else if back <= at / 16 + 1 {
        // Chars can skip blocks of bytes forwards. Prefer the backwards
        // scan only for short suffixes.
        chars.nth_back(back - 1);
        chars.as_str().len()
    } else {
        chars.nth(at - 1);
        text.len() - chars.as_str().len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::Slot;

    #[test]
    fn impossible_string_sizes_abort_at_the_join() {
        use gcsl2_diagnostics::{FileId, TextRange};
        let span = Span::new(FileId::from_index(3), TextRange::default());
        for size in [usize::MAX.checked_add(1), Some(usize::MAX)] {
            let error = buffer(size, span).unwrap_err();
            assert!(error.is_abort());
            assert_eq!(error.span, span);
            assert_eq!(error.kind, ErrorKind::string_too_large());
        }
    }

    #[test]
    fn lengths_match_live_allocations_not_byte_counts() {
        let slot = SlotRef {
            up: 1,
            slot: Slot::new(0),
        };
        let ascii: Arc<str> = "a".repeat(4096).into();
        let other: Arc<str> = "📦".repeat(1024).into();
        let owner = Lazy::done(Value::String(other.clone()));
        let mut cache = Cache::default();
        assert_eq!(cache.measure(&ascii), 4096);
        cache.observe(slot, &owner);
        assert_eq!(cache.measure(&other), 1024);
        assert!(matches!(cache.length, Length::Found(_, Some(1024))));
        assert_eq!(cache.measure(&other), 1024);
        assert_eq!(cache.measure(&ascii), 4096);
        cache.observe(slot, &owner);
        drop(owner);
        assert_eq!(cache.measure(&other), 1024);
        assert!(matches!(cache.length, Length::Looking(4096)));
        assert_eq!(Arc::strong_count(&other), 1);
        assert_eq!(Arc::weak_count(&other), 0);
    }

    #[test]
    fn only_shared_text_hints_survive_a_fill() {
        let text: Arc<str> = "a".repeat(1024).into();
        let owner = Lazy::done(Value::String(text.clone()));
        let shared = owner.clone();
        let mut cache = Cache {
            cursor: Cursor {
                owner: Some(owner.downgrade()),
                len: 1024,
                ..Cursor::default()
            },
            length: Length::Found(owner.downgrade(), Some(1024)),
        };
        cache.release_private();
        assert!(cache.cursor.matches(&text));
        assert!(matches!(cache.length, Length::Found(_, _)));
        drop(shared);
        cache.release_private();
        assert!(cache.cursor.owner.is_none());
        assert!(matches!(cache.length, Length::Empty));
    }

    #[test]
    fn a_cursor_follows_scalars_in_both_directions() {
        for input in [
            String::new(),
            "ascii".repeat(300),
            "📦/e\u{301}té/路径".repeat(200),
        ] {
            let text: Arc<str> = input.into();
            let mut bytes: Vec<_> = text.char_indices().map(|(byte, _)| byte).collect();
            let len = bytes.len();
            bytes.push(text.len());
            let mut cursor = Cursor {
                len,
                ..Cursor::default()
            };
            for from in (0..=len)
                .chain((0..=len).rev())
                .chain((0..=len).map(|i| i * 499 % (len + 1)))
            {
                for to in [from, (from + 1).min(len), (from + 59).min(len), len] {
                    let slice = cursor.slice(text.clone(), from, to);
                    assert_eq!(&*slice, &text[bytes[from]..bytes[to]]);
                    assert_eq!(Arc::ptr_eq(&slice, &text), from == 0 && to == len);
                }
            }
        }
    }

    #[test]
    fn a_cursor_does_not_hold_the_string_or_its_backing_allocation() {
        let input = "pkgs/βeta/📦".repeat(300);
        let text: Arc<str> = input.as_str().into();
        let owner = Lazy::done(Value::String(text.clone()));
        let mut cursor = Cursor {
            owner: Some(owner.downgrade()),
            len: text.chars().count(),
            ..Cursor::default()
        };
        let part = cursor.slice(text.clone(), 5, 6);
        assert!(cursor.matches(&text));
        assert!(!cursor.matches(&input.into()));
        drop(owner);
        assert!(!cursor.matches(&text));
        assert_eq!(Arc::strong_count(&text), 1);
        assert_eq!(Arc::weak_count(&text), 0);
        assert_eq!(&*part, "β");
    }
}
