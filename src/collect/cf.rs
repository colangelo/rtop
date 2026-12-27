//! The bits of CoreFoundation the collectors need (rtop; original, not ported).

use std::ffi::{CStr, CString, c_char, c_int, c_void};

pub type CFTypeRef = *const c_void;

const UTF8: u32 = 0x0800_0100;
const ASCII: u32 = 0x0600;
const SINT32: c_int = 3;
const SINT64: c_int = 4;

/// CoreFoundation's callback structs: only their address is used, so their size does not matter here
#[repr(C)]
struct CallBacks {
    _opaque: [u8; 0],
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFTypeDictionaryKeyCallBacks: CallBacks;
    static kCFTypeDictionaryValueCallBacks: CallBacks;
    fn CFRelease(value: CFTypeRef);
    fn CFArrayGetCount(array: CFTypeRef) -> isize;
    fn CFArrayGetValueAtIndex(array: CFTypeRef, index: isize) -> CFTypeRef;
    fn CFDictionaryCreate(
        allocator: CFTypeRef,
        keys: *const CFTypeRef,
        values: *const CFTypeRef,
        count: isize,
        key_callbacks: *const CallBacks,
        value_callbacks: *const CallBacks,
    ) -> CFTypeRef;
    fn CFDictionaryGetValue(dictionary: CFTypeRef, key: CFTypeRef) -> CFTypeRef;
    fn CFStringCreateWithCString(
        allocator: CFTypeRef,
        text: *const c_char,
        encoding: u32,
    ) -> CFTypeRef;
    fn CFStringGetCString(text: CFTypeRef, buffer: *mut c_char, size: isize, encoding: u32) -> u8;
    fn CFNumberCreate(allocator: CFTypeRef, kind: c_int, value: *const c_void) -> CFTypeRef;
    fn CFNumberGetValue(number: CFTypeRef, kind: c_int, value: *mut c_void) -> u8;
    fn CFBooleanGetValue(boolean: CFTypeRef) -> u8;
    static kCFTypeArrayCallBacks: CallBacks;
    fn CFArrayCreateMutable(
        allocator: CFTypeRef,
        capacity: isize,
        callbacks: *const CallBacks,
    ) -> CFTypeRef;
    fn CFArrayAppendValue(array: CFTypeRef, value: CFTypeRef);
    fn CFDictionaryCreateMutableCopy(
        allocator: CFTypeRef,
        capacity: isize,
        dictionary: CFTypeRef,
    ) -> CFTypeRef;
    fn CFDictionarySetValue(dictionary: CFTypeRef, key: CFTypeRef, value: CFTypeRef);
    fn CFGetTypeID(value: CFTypeRef) -> usize;
    fn CFArrayGetTypeID() -> usize;
    fn CFDataGetTypeID() -> usize;
    fn CFNumberGetTypeID() -> usize;
    fn CFStringGetTypeID() -> usize;
    fn CFDictionaryGetTypeID() -> usize;
    fn CFDataGetLength(data: CFTypeRef) -> isize;
    fn CFDataGetBytePtr(data: CFTypeRef) -> *const u8;
}

/// An object this program owns (from a Create or Copy function): released on drop, never null
pub struct Owned(CFTypeRef);

impl Owned {
    /// # Safety
    /// <value> is null or a CoreFoundation object whose reference the caller hands over.
    pub unsafe fn new(value: CFTypeRef) -> Option<Self> {
        // not then_some: that makes the Owned first, and dropping one that holds null kills the process
        (!value.is_null()).then(|| Self(value))
    }

    pub fn as_ref(&self) -> CFTypeRef {
        self.0
    }

    pub fn string(text: &str) -> Option<Self> {
        let text = CString::new(text).ok()?;
        // SAFETY: a NUL-terminated UTF-8 string; Create hands the reference over.
        unsafe {
            Self::new(CFStringCreateWithCString(
                std::ptr::null(),
                text.as_ptr(),
                UTF8,
            ))
        }
    }

    fn number(value: i32) -> Option<Self> {
        // SAFETY: SINT32 says the pointer is to an i32; Create hands the reference over.
        unsafe {
            Self::new(CFNumberCreate(
                std::ptr::null(),
                SINT32,
                (&raw const value).cast(),
            ))
        }
    }

    /// A dictionary of numbers
    pub fn numbers<const N: usize>(entries: [(&str, i32); N]) -> Option<Self> {
        let mut owned = Vec::new();
        for (key, value) in entries {
            owned.push((Self::string(key)?, Self::number(value)?));
        }
        let keys: Vec<CFTypeRef> = owned.iter().map(|(k, _)| k.0).collect();
        let values: Vec<CFTypeRef> = owned.iter().map(|(_, v)| v.0).collect();
        // SAFETY: both arrays hold N live objects; the type callbacks make the dictionary retain them.
        unsafe {
            Self::new(CFDictionaryCreate(
                std::ptr::null(),
                keys.as_ptr(),
                values.as_ptr(),
                N as isize,
                &raw const kCFTypeDictionaryKeyCallBacks,
                &raw const kCFTypeDictionaryValueCallBacks,
            ))
        }
    }

    /// The elements of a CFArray, valid while <self> lives
    ///
    /// # Safety
    /// <self> is a CFArray.
    pub unsafe fn elements(&self) -> impl Iterator<Item = CFTypeRef> + '_ {
        // SAFETY: the caller says this is an array, and the indexes stay inside it.
        let count = unsafe { CFArrayGetCount(self.0) };
        (0..count).map(|i| unsafe { CFArrayGetValueAtIndex(self.0, i) })
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: not null, and this is the one reference `new` took over.
        unsafe { CFRelease(self.0) }
    }
}

/// # Safety
/// <text> is a CFString.
pub unsafe fn to_string(text: CFTypeRef) -> Option<String> {
    let mut buffer = [0 as c_char; 200];
    // SAFETY: the size given is the buffer's; on success the text is NUL-terminated.
    unsafe {
        (CFStringGetCString(text, buffer.as_mut_ptr(), buffer.len() as isize, UTF8) != 0).then(
            || {
                CStr::from_ptr(buffer.as_ptr())
                    .to_string_lossy()
                    .into_owned()
            },
        )
    }
}

/// # Safety
/// <dictionary> is a CFDictionary with string keys, and what it holds at <key> is a CFNumber.
pub unsafe fn get_i32(dictionary: CFTypeRef, key: &str) -> Option<i32> {
    let key = Owned::string(key)?;
    let mut out = 0i32;
    // SAFETY: as the caller says; SINT32 matches the i32 written to.
    unsafe {
        let value = CFDictionaryGetValue(dictionary, key.0);
        (!value.is_null() && CFNumberGetValue(value, SINT32, (&raw mut out).cast()) != 0)
            .then_some(out)
    }
}

/// # Safety
/// <dictionary> is a CFDictionary with string keys, and what it holds at <key> is a CFBoolean.
pub unsafe fn get_bool(dictionary: CFTypeRef, key: &str) -> Option<bool> {
    let key = Owned::string(key)?;
    // SAFETY: as the caller says.
    unsafe {
        let value = CFDictionaryGetValue(dictionary, key.0);
        (!value.is_null()).then(|| CFBooleanGetValue(value) != 0)
    }
}

/// The elements of the list a dictionary holds at <key>, valid while the dictionary lives
///
/// # Safety
/// <dictionary> is a CFDictionary with string keys.
pub unsafe fn list<'a>(
    dictionary: &'a Owned,
    key: &str,
) -> Option<impl Iterator<Item = CFTypeRef> + 'a> {
    let key = Owned::string(key)?;
    // SAFETY: as the caller says; the value is checked to be an array, and the indexes stay inside it.
    unsafe {
        let array = CFDictionaryGetValue(dictionary.0, key.0);
        let is_array = !array.is_null() && CFGetTypeID(array) == CFArrayGetTypeID();
        is_array.then(|| {
            (0..CFArrayGetCount(array))
                .map(move |i| CFArrayGetValueAtIndex(array, i))
                .filter(|v| !v.is_null())
        })
    }
}

/// A mutable copy of a dictionary, whose list at <key> has only the elements <keep> wants
///
/// # Safety
/// <dictionary> is a CFDictionary with string keys.
pub unsafe fn copy_with_list(
    dictionary: &Owned,
    key: &str,
    keep: impl Fn(CFTypeRef) -> bool,
) -> Option<Owned> {
    // SAFETY: as the caller says; Create results are owned; the array and the copy retain what they are given.
    unsafe {
        let kept = Owned::new(CFArrayCreateMutable(
            std::ptr::null(),
            0,
            &raw const kCFTypeArrayCallBacks,
        ))?;
        for item in list(dictionary, key)?.filter(|&item| keep(item)) {
            CFArrayAppendValue(kept.0, item);
        }
        let copy = Owned::new(CFDictionaryCreateMutableCopy(
            std::ptr::null(),
            0,
            dictionary.0,
        ))?;
        CFDictionarySetValue(copy.0, Owned::string(key)?.0, kept.0);
        Some(copy)
    }
}

/// The bytes of a CFData; empty for anything else
pub fn bytes(data: &Owned) -> &[u8] {
    // SAFETY: the type is checked; the pointer and length describe the data's own bytes, which live as long as it does.
    unsafe {
        if CFGetTypeID(data.0) != CFDataGetTypeID() || CFDataGetLength(data.0) == 0 {
            return &[];
        }
        std::slice::from_raw_parts(CFDataGetBytePtr(data.0), CFDataGetLength(data.0) as usize)
    }
}

/// # Safety
/// <value> is null or a CoreFoundation object.
unsafe fn as_i64(value: CFTypeRef) -> Option<i64> {
    let mut out = 0i64;
    // SAFETY: the type is checked; SINT64 matches the i64 written to.
    unsafe {
        let is_number = !value.is_null() && CFGetTypeID(value) == CFNumberGetTypeID();
        // 0 also when the number does not fit
        (is_number && CFNumberGetValue(value, SINT64, (&raw mut out).cast()) != 0).then_some(out)
    }
}

/// The number that <value> is, if it is one
pub fn number(value: &Owned) -> Option<i64> {
    // SAFETY: an owned object is one of CoreFoundation's.
    unsafe { as_i64(value.0) }
}

/// The number at <key>; None for anything else, also where <dictionary> is none
pub fn number_at(dictionary: &Owned, key: &Owned) -> Option<i64> {
    // SAFETY: the types are checked; the value lives as long as the dictionary.
    unsafe {
        (CFGetTypeID(dictionary.0) == CFDictionaryGetTypeID())
            .then(|| as_i64(CFDictionaryGetValue(dictionary.0, key.0)))
            .flatten()
    }
}

/// The text that <value> is, if it is one
pub fn text(value: &Owned) -> Option<String> {
    // SAFETY: the type is checked.
    unsafe { (CFGetTypeID(value.0) == CFStringGetTypeID()).then(|| to_string(value.0))? }
}

/// btop's `getCFNumber`: the number at <key> as an int64, 0 when there is none
///
/// # Safety
/// <dictionary> is a CFDictionary whose value at <key>, if any, is a CFNumber.
pub unsafe fn get_i64(dictionary: CFTypeRef, key: &Owned) -> i64 {
    let mut out = 0i64;
    // SAFETY: as the caller says; SINT64 matches the i64 written to.
    unsafe {
        let value = CFDictionaryGetValue(dictionary, key.0);
        if !value.is_null() {
            CFNumberGetValue(value, SINT64, (&raw mut out).cast());
        }
    }
    out
}

/// # Safety
/// <boolean> is a CFBoolean.
pub unsafe fn boolean(boolean: CFTypeRef) -> bool {
    // SAFETY: as the caller says.
    unsafe { CFBooleanGetValue(boolean) != 0 }
}

/// <text> in ASCII, as btop's `getCFString` reads it into its buffer of 200 bytes; "" when it does not fit
///
/// # Safety
/// <text> is a CFString.
pub unsafe fn ascii_into(text: CFTypeRef, buffer: &mut [u8; 200]) -> &str {
    // SAFETY: the size given is the buffer's; on success the text is NUL-terminated.
    let ok = unsafe { CFStringGetCString(text, buffer.as_mut_ptr().cast(), 200, ASCII) != 0 };
    if !ok {
        return "";
    }
    let len = buffer.iter().position(|&b| b == 0).unwrap_or(0);
    std::str::from_utf8(&buffer[..len]).unwrap_or("")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A sensor without a temperature answers null (the MacBook's light sensor does)
    #[test]
    fn null_is_none_and_is_not_released() {
        // SAFETY: null is allowed.
        assert!(unsafe { Owned::new(std::ptr::null()) }.is_none());
    }

    #[test]
    fn numbers_and_strings_come_back() {
        let dictionary =
            Owned::numbers([("PrimaryUsagePage", 0xff00), ("PrimaryUsage", 5)]).unwrap();
        // SAFETY: a dictionary of numbers, and a string.
        unsafe {
            assert_eq!(
                get_i32(dictionary.as_ref(), "PrimaryUsagePage"),
                Some(0xff00)
            );
            assert_eq!(get_i32(dictionary.as_ref(), "missing"), None);
            assert_eq!(
                to_string(Owned::string("tdie °C").unwrap().as_ref()).as_deref(),
                Some("tdie °C")
            );
        }
    }
}
