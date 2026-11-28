//! A fixed-capacity UTF-8 string (names and paths; no allocation).

/// Up to `N` bytes of UTF-8; pushes past the capacity are cut at a
/// character boundary.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Text<const N: usize> {
    buf: [u8; N],
    len: usize,
}

impl<const N: usize> core::fmt::Debug for Text<N> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        core::fmt::Debug::fmt(self.as_str(), f)
    }
}

impl<const N: usize> Default for Text<N> {
    fn default() -> Self {
        Text { buf: [0; N], len: 0 }
    }
}

impl<const N: usize> Text<N> {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// `s` (cut at the capacity).
    #[must_use]
    pub fn of(s: &str) -> Self {
        let mut t = Self::default();
        t.push(s);
        t
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        core::str::from_utf8(self.buf.get(..self.len).unwrap_or(&[])).unwrap_or("")
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.len
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn clear(&mut self) {
        self.len = 0;
    }

    /// Room left in bytes.
    #[must_use]
    pub fn room(&self) -> usize {
        N - self.len
    }

    /// Append as much of `s` as fits; returns whether all of it did.
    pub fn push(&mut self, s: &str) -> bool {
        for c in s.chars() {
            if !self.push_char(c) {
                return false;
            }
        }
        true
    }

    pub fn push_char(&mut self, c: char) -> bool {
        let mut b = [0u8; 4];
        let e = c.encode_utf8(&mut b).as_bytes();
        match self.buf.get_mut(self.len..self.len + e.len()) {
            Some(d) => {
                d.copy_from_slice(e);
                self.len += e.len();
                true
            }
            None => false,
        }
    }

    /// Append `v` in decimal, zero-padded to `width`.
    pub fn push_num(&mut self, v: u32, width: usize) {
        let mut d = [0u8; 10];
        let mut n = 0;
        let mut x = v;
        loop {
            d[n] = b'0' + (x % 10) as u8;
            n += 1;
            x /= 10;
            if x == 0 {
                break;
            }
        }
        for _ in n..width {
            self.push_char('0');
        }
        for i in (0..n).rev() {
            self.push_char(char::from(d[i]));
        }
    }

    /// Cut to at most `n` bytes (at a character boundary).
    pub fn truncate(&mut self, n: usize) {
        let s = self.as_str();
        if n >= s.len() {
            return;
        }
        let mut e = n;
        while !s.is_char_boundary(e) {
            e -= 1;
        }
        self.len = e;
    }

    /// Trailing spaces and dots removed (FAT names cannot end in them).
    pub fn trim_end_fat(&mut self) {
        while self.as_str().ends_with([' ', '.']) {
            self.len -= 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn push_cut_and_numbers() {
        let mut t = Text::<8>::new();
        assert!(t.push("ab"));
        t.push_num(7, 3);
        assert_eq!(t.as_str(), "ab007");
        assert!(!t.push("ééé"));
        assert_eq!(t.as_str(), "ab007é");
        t.truncate(6);
        assert_eq!(t.as_str(), "ab007");
        let mut u = Text::<16>::of("Name. . ");
        u.trim_end_fat();
        assert_eq!(u.as_str(), "Name");
    }
}
