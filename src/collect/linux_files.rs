// Copyright 2026 Alfredo Colangelo. Licensed under the Apache License, Version 2.0.

//! Reading the files of /proc and /sys with few system calls. Most of an update's cost on Linux is the kernel's: a file that
//! stays open is read again for about half of what it costs to open it, read it and close it.

use std::fs::File;
use std::io::Read;
use std::os::unix::fs::FileExt;
use std::path::Path;

/// More than most of these files hold. std's own `read` asks for the size, which is 0 in /proc, and then begins with 32 bytes
const ROOM: usize = 8192;

struct Plain<'a>(&'a File);

impl Read for Plain<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.0.read(buf)
    }
}

/// A file read from its start, wherever it was read to before
struct FromStart<'a>(&'a File, u64);

impl Read for FromStart<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let read = self.0.read_at(buf, self.1)?;
        self.1 += read as u64;
        Ok(read)
    }
}

fn fill(mut from: impl Read, text: &mut Vec<u8>) -> std::io::Result<usize> {
    text.clear();
    text.reserve(ROOM);
    from.read_to_end(text)
}

/// The file <path> into <text>. None when it cannot be opened; what could be read of it when that fails
pub fn read(path: &Path, text: &mut Vec<u8>) -> Option<()> {
    let file = File::open(path).ok()?;
    let _ = fill(Plain(&file), text);
    Some(())
}

/// A file of the kernel that stays open between two updates
#[derive(Default)]
pub struct Kept(Option<File>);

impl Kept {
    /// As `read`. A file that gives nothing any more is opened again: what it was about has gone, and its path may stand for
    /// something new
    pub fn read(&mut self, path: &Path, text: &mut Vec<u8>) -> Option<()> {
        if let Some(file) = &self.0
            && fill(FromStart(file, 0), text).is_ok_and(|read| read > 0)
        {
            return Some(());
        }
        self.0 = None;
        let file = File::open(path).ok()?;
        let _ = fill(FromStart(&file, 0), text);
        self.0 = Some(file);
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_kept_file_shows_what_is_in_it_now() {
        let path = std::env::temp_dir().join(format!("rtop-kept-{}", std::process::id()));
        let (mut kept, mut text) = (Kept::default(), Vec::new());
        assert_eq!(kept.read(&path, &mut text), None);
        let long = "x".repeat(3 * ROOM);
        for now in ["one", "a longer one", "2", &long, ""] {
            std::fs::write(&path, now).unwrap();
            assert_eq!(kept.read(&path, &mut text), Some(()));
            assert_eq!(text, now.as_bytes());
            assert_eq!(read(&path, &mut text), Some(()));
            assert_eq!(text, now.as_bytes());
        }
        std::fs::remove_file(&path).unwrap();
        assert_eq!(kept.read(&path, &mut text), None, "it is empty, and gone");
        assert_eq!(read(&path, &mut text), None);
    }
}
