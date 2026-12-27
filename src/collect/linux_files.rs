// Copyright 2026 Alfredo Colangelo. Licensed under the Apache License, Version 2.0.

//! Reading the files of /proc and /sys with few system calls. Most of an update's cost on Linux is the kernel's: a file that
//! stays open is read again for about half of what it costs to open it, read it and close it.

use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};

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

/// The small files of /sys that are read at every update: sensors, frequencies, a battery. They stay open, and one call reads
/// each: the kernel gives such a file in one piece, of a page at most. It belongs to its device: when that has gone, reading
/// it fails, and the path is opened again
pub struct Attributes {
    open: HashMap<PathBuf, File>,
    buffer: Box<[u8; ROOM]>,
}

impl Default for Attributes {
    fn default() -> Self {
        Self {
            open: HashMap::new(),
            buffer: Box::new([0; ROOM]),
        }
    }
}

impl Attributes {
    /// A machine with hundreds of cores has as many sensors: beyond this many, files are opened each time
    const MOST: usize = 128;

    /// What is in the file now. None when it cannot be opened or read
    pub fn read(&mut self, path: &Path) -> Option<&[u8]> {
        if let Some(file) = self.open.get(path) {
            match file.read_at(&mut self.buffer[..], 0) {
                Ok(read) if read > 0 => return Some(&self.buffer[..read]),
                _ => self.open.remove(path),
            };
        }
        let file = File::open(path).ok()?;
        let read = file.read_at(&mut self.buffer[..], 0).ok()?;
        if read > 0 && self.open.len() < Self::MOST {
            self.open.insert(path.into(), file);
        }
        Some(&self.buffer[..read])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_attribute_shows_what_is_in_it_now() {
        let dir = std::env::temp_dir().join(format!("rtop-attributes-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (temp, power) = (dir.join("temp1_input"), dir.join("power_now"));
        let mut attributes = Attributes::default();
        assert_eq!(attributes.read(&temp), None);
        for now in ["45000\n", "101000\n", "9\n", "", "52000\n"] {
            std::fs::write(&temp, now).unwrap();
            std::fs::write(&power, "7").unwrap();
            assert_eq!(attributes.read(&temp), Some(now.as_bytes()));
            assert_eq!(attributes.read(&power), Some(&b"7"[..]));
        }
        assert_eq!(attributes.open.len(), 2);
        // a device that goes: here its file only becomes empty, as reading it fails in /sys alone
        std::fs::write(&temp, "").unwrap();
        std::fs::remove_file(&temp).unwrap();
        assert_eq!(attributes.read(&temp), None);
        std::fs::write(&temp, "61000\n").unwrap();
        assert_eq!(
            attributes.read(&temp),
            Some(&b"61000\n"[..]),
            "it came back"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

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
