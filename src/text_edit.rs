// Port of `Draw::TextEdit` from btop_draw.cpp and btop_draw.hpp (btop v1.4.8)
// Copyright 2021 Aristocratos, 2026 Alfredo Colangelo. Licensed under the Apache License, Version 2.0.

//! The one-line text entry of the options menu (and of the process filter).

use crate::tools::{fx, isint, luresize, ulen, uresize};

#[derive(Clone, Debug, Default)]
pub struct TextEdit {
    /// Cursor position in bytes
    pos: usize,
    /// Cursor position in characters
    upos: usize,
    numeric: bool,
    pub text: String,
}

impl TextEdit {
    pub fn new(text: String, numeric: bool) -> Self {
        Self {
            pos: text.len(),
            upos: ulen(&text),
            numeric,
            text,
        }
    }

    /// Edit the text for `key`; false if the key does nothing here
    pub fn command(&mut self, key: &str) -> bool {
        if key == "left" && self.upos > 0 {
            self.upos -= 1;
            self.pos = uresize(&self.text, self.upos).len();
        } else if key == "right" && self.pos < self.text.len() {
            self.upos += 1;
            self.pos = uresize(&self.text, self.upos).len();
        } else if key == "home" && !self.text.is_empty() && self.pos > 0 {
            self.pos = 0;
            self.upos = 0;
        } else if key == "end" && !self.text.is_empty() && self.pos < self.text.len() {
            self.pos = self.text.len();
            self.upos = ulen(&self.text);
        } else if key == "backspace" && self.pos > 0 {
            self.upos -= 1;
            let first = uresize(&self.text, self.upos);
            if self.pos == self.text.len() {
                self.pos = first.len();
                self.text = first;
            } else {
                let rest = luresize(&self.text[self.pos..], ulen(&self.text) - self.upos - 1);
                self.pos = first.len();
                self.text = first + &rest;
            }
        } else if key == "delete" && self.pos < self.text.len() {
            let first = uresize(&self.text, self.upos + 1);
            self.text = uresize(&first, ulen(&first) - 1) + &self.text[first.len()..];
        } else if key == "space" && !self.numeric {
            self.text.insert(self.pos, ' ');
            self.pos += 1;
            self.upos += 1;
        } else if ulen(key) == 1 {
            if self.numeric && !isint(key) {
                return false;
            }
            self.text.insert_str(self.pos, key);
            self.pos += key.len();
            self.upos += 1;
        } else {
            return false;
        }
        true
    }

    /// The text with the cursor underlined, at most `limit` characters wide if `limit` is not 0 (`operator()`)
    pub fn render(&self, limit: usize) -> String {
        let text = &self.text;
        if text.is_empty() {
            return format!("{} {}", fx::UL, fx::UUL);
        }
        let mut c_upos = self.upos;
        let out = if limit > 0 && ulen(text) + 1 > limit {
            // round(limit / 2)
            let half = limit.div_ceil(2);
            let before = &text[..self.pos];
            let first = if self.upos + half > ulen(text) {
                luresize(before, limit - (ulen(text) - self.upos))
            } else if self.upos.wrapping_sub(half) < 1 {
                // btop subtracts unsigned numbers: true only when the cursor is exactly half a field in
                before.to_string()
            } else {
                luresize(before, half)
            };
            c_upos = ulen(&first);
            let rest = uresize(&text[self.pos..], limit - ulen(&first));
            first + &rest
        } else {
            text.clone()
        };
        let len = ulen(&out);
        if c_upos == 0 {
            format!(
                "{}{}{}{}",
                fx::UL,
                uresize(&out, 1),
                fx::UUL,
                luresize(&out, len - 1)
            )
        } else if c_upos == len {
            format!("{out}{} {}", fx::UL, fx::UUL)
        } else {
            format!(
                "{}{}{}{}{}",
                uresize(&out, c_upos),
                fx::UL,
                luresize(&uresize(&out, c_upos + 1), 1),
                fx::UUL,
                luresize(&out, len - c_upos - 1)
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typed(edit: &mut TextEdit, keys: &[&str]) -> String {
        for key in keys {
            edit.command(key);
        }
        edit.text.clone()
    }

    /// The cursor as `[c]`
    fn shown(edit: &TextEdit, limit: usize) -> String {
        edit.render(limit)
            .replace(fx::UL, "[")
            .replace(fx::UUL, "]")
    }

    #[test]
    fn keys_edit_at_the_cursor() {
        let mut e = TextEdit::new("abc".into(), false);
        assert_eq!(typed(&mut e, &["d", "space", "é"]), "abcd é");
        assert_eq!(typed(&mut e, &["left", "left", "x"]), "abcdx é");
        assert_eq!(typed(&mut e, &["backspace", "backspace"]), "abc é");
        assert_eq!(typed(&mut e, &["home", "delete", "z"]), "zbc é");
        assert_eq!(typed(&mut e, &["end", "!"]), "zbc é!");
        for key in ["home", "end", "enter", "up", "f1"] {
            e.command("end");
            assert_eq!(e.command(key), key == "home", "{key}");
        }
        e.command("home");
        assert!(!e.command("left") && !e.command("backspace"));
        e.command("end");
        assert!(!e.command("right") && !e.command("delete"));
    }

    #[test]
    fn a_numeric_field_takes_digits_only() {
        let mut e = TextEdit::new("20".into(), true);
        assert!(!e.command("a") && !e.command("space") && !e.command("-"));
        assert_eq!(typed(&mut e, &["0", "backspace", "5"]), "205");
    }

    #[test]
    fn the_cursor_is_underlined() {
        let mut e = TextEdit::new(String::new(), false);
        assert_eq!(shown(&e, 24), "[ ]");
        e = TextEdit::new("abc".into(), false);
        assert_eq!(shown(&e, 24), "abc[ ]");
        e.command("left");
        assert_eq!(shown(&e, 24), "ab[c]");
        e.command("home");
        assert_eq!(shown(&e, 24), "[a]bc");
    }

    #[test]
    fn a_long_text_scrolls_with_the_cursor() {
        let text: String = ('a'..='z').chain('A'..='N').collect();
        let mut e = TextEdit::new(text, false);
        assert_eq!(shown(&e, 24), "qrstuvwxyzABCDEFGHIJKLMN[ ]");
        e.command("home");
        assert_eq!(shown(&e, 24), "[a]bcdefghijklmnopqrstuvwx");
        for _ in 0..20 {
            e.command("right");
        }
        assert_eq!(shown(&e, 24), "ijklmnopqrst[u]vwxyzABCDEF");
    }
}
