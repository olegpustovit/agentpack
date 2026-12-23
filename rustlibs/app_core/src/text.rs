//! Text a frame formats, in buffers that are used again: a warm frame allocates nothing for it.

use std::cell::RefCell;
use std::fmt::{self, Write as _};
use std::ops::{Deref, DerefMut};

/// More, or larger, buffers than a frame needs are freed.
const SPARES: usize = 256;
const LARGEST: usize = 16 * 1024;

thread_local! { static SPARE: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) }; }

/// A `String` that hands its buffer to the next `Text` when dropped.
#[derive(Debug)]
pub struct Text(String);

/// `format!` into a [`Text`].
#[macro_export]
macro_rules! text { ($($args:tt)*) => { $crate::text::Text::format(format_args!($($args)*)) }; }

impl Text {
    #[inline(never)]
    pub fn format(args: fmt::Arguments<'_>) -> Self {
        let mut text = Self::default();
        let _ = text.write_fmt(args);
        text
    }

    /// Every letter in lower case.
    pub fn lowercase(from: &str) -> Self {
        from.chars().flat_map(char::to_lowercase).collect()
    }

    /// The parts that are not empty, with `between` them.
    pub fn joined(between: &str, parts: impl IntoIterator<Item = impl AsRef<str>>) -> Self {
        let mut text = Self::default();
        for part in parts { text.add(between, part.as_ref()); }
        text
    }

    /// [`Self::joined`] for parts that may be missing.
    pub fn joined_some(between: &str, parts: &[Option<Text>]) -> Self { Self::joined(between, parts.iter().flatten()) }

    #[inline(never)]
    fn add(&mut self, between: &str, part: &str) {
        if part.is_empty() { return; }
        if !self.is_empty() { self.push_str(between); }
        self.push_str(part);
    }
}

impl Default for Text {
    #[inline(never)]
    fn default() -> Self { Self(SPARE.try_with(|spare| spare.borrow_mut().pop()).ok().flatten().unwrap_or_default()) }
}

impl Drop for Text {
    #[inline(never)]
    fn drop(&mut self) {
        let mut buffer = std::mem::take(&mut self.0);
        if buffer.capacity() == 0 || buffer.capacity() > LARGEST { return; }
        buffer.clear();
        let _ = SPARE.try_with(|spare| { let mut spare = spare.borrow_mut(); if spare.len() < SPARES { spare.push(buffer); } });
    }
}

impl Deref for Text { type Target = String; fn deref(&self) -> &String { &self.0 } }
impl DerefMut for Text { fn deref_mut(&mut self) -> &mut String { &mut self.0 } }
impl AsRef<str> for Text { fn as_ref(&self) -> &str { &self.0 } }
impl fmt::Display for Text { fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.pad(&self.0) } }
impl Clone for Text { fn clone(&self) -> Self { self.0.as_str().into() } }
impl PartialEq for Text { fn eq(&self, other: &Self) -> bool { self.0 == other.0 } }
impl PartialEq<str> for Text { fn eq(&self, other: &str) -> bool { self.0 == other } }
impl PartialEq<&str> for Text { fn eq(&self, other: &&str) -> bool { self.0 == *other } }
impl PartialEq<Text> for &str { fn eq(&self, other: &Text) -> bool { *self == other.0 } }
impl FromIterator<char> for Text { fn from_iter<I: IntoIterator<Item = char>>(letters: I) -> Self { let mut text = Self::default(); text.extend(letters); text } }
impl From<&str> for Text { #[inline(never)] fn from(from: &str) -> Self { let mut text = Self::default(); text.push_str(from); text } }
impl From<Text> for String { fn from(mut text: Text) -> Self { std::mem::take(&mut text.0) } }
impl From<Text> for Box<str> { fn from(text: Text) -> Self { text.0.as_str().into() } }

#[cfg(test)]
#[test]
fn a_dropped_text_lends_its_buffer_to_the_next() {
    let first = text!("{} of {}", 1, 2);
    assert_eq!(first, "1 of 2");
    let buffer = first.as_ptr();
    drop(first);
    let next = Text::joined(" · ", ["a", "", "b"]);
    assert_eq!((next.as_str(), next.as_ptr()), ("a · b", buffer));
}
