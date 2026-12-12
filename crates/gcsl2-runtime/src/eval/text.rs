//! Translate scalar positions to UTF-8 byte offsets. Copy only the result,
//! so a small slice never keeps the rest of the source string alive.

use std::sync::Arc;

use super::{Machine, NodeId, NodeKind, Value};
use crate::lazy::WeakLazy;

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

impl Machine<'_> {
    pub(super) fn text_cursor(&mut self, source: NodeId, text: &Arc<str>) -> &mut Cursor {
        // Looking up a slot costs more than counting a small string.
        let owner = if text.len() < 1024 {
            None
        } else {
            if self.text.matches(text) {
                return &mut self.text;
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
        self.text = Cursor {
            owner,
            len: text.chars().count(),
            scalar: 0,
            byte: 0,
        };
        debug_assert!(self.text.owner.is_none() || self.text.matches(text));
        &mut self.text
    }
}

impl Cursor {
    fn matches(&self, text: &Arc<str>) -> bool {
        // The cell is set once. Compare the allocations while both are
        // live so reuse of a previous string's address cannot match.
        self.owner
            .as_ref()
            .and_then(WeakLazy::upgrade)
            .is_some_and(|owner| {
                matches!(
                    owner.computed().map(Value::plain_ref),
                    Some(Value::String(s)) if Arc::ptr_eq(s, text)
                )
            })
    }

    pub(super) fn slice(&mut self, text: Arc<str>, from: usize, to: usize) -> Arc<str> {
        if from == 0 && to == self.len {
            return text;
        }
        self.byte = if from >= self.scalar {
            let tail = &text[self.byte..];
            self.byte + boundary(tail, self.len - self.scalar, from - self.scalar)
        } else {
            boundary(&text[..self.byte], self.scalar, from)
        };
        self.scalar = from;
        let rest = &text[self.byte..];
        let end = boundary(rest, self.len - from, to - from);
        Arc::from(&rest[..end])
    }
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
    use crate::lazy::Lazy;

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
