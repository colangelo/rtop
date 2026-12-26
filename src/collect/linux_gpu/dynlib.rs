// rtop, Apache-2.0; original, not ported.

//! Libraries that are looked for while the program runs. rtop starts on a machine without them.

use std::ffi::{CStr, CString, c_char, c_int, c_void};

const RTLD_LAZY: c_int = 1;

unsafe extern "C" {
    fn dlopen(name: *const c_char, flags: c_int) -> *mut c_void;
    fn dlsym(library: *mut c_void, name: *const c_char) -> *mut c_void;
    fn dlclose(library: *mut c_void) -> c_int;
}

pub struct Library(*mut c_void);

// SAFETY: the handle is only given to the three functions above, which take it from any thread.
unsafe impl Send for Library {}
unsafe impl Sync for Library {}

impl Library {
    /// The first of <names> that the system finds
    pub fn open(names: &[&CStr]) -> Option<Self> {
        let open = |name: &&CStr| {
            // SAFETY: a string that ends in 0. A library's own start code runs, as it does in btop.
            let handle = unsafe { dlopen(name.as_ptr(), RTLD_LAZY) };
            (!handle.is_null()).then_some(Self(handle))
        };
        names.iter().find_map(open)
    }

    pub fn has(&self, name: &str) -> bool {
        self.address(name).is_some()
    }

    fn address(&self, name: &str) -> Option<*mut c_void> {
        let name = CString::new(name).ok()?;
        // SAFETY: an open library and a string that ends in 0
        let address = unsafe { dlsym(self.0, name.as_ptr()) };
        (!address.is_null()).then_some(address)
    }

    /// The function <name>.
    ///
    /// # Safety
    /// <F> is a function pointer with that function's own arguments and answer.
    pub unsafe fn function<F: Copy>(&self, name: &str) -> Option<F> {
        const { assert!(size_of::<F>() == size_of::<*mut c_void>()) };
        let address = self.address(name)?;
        // SAFETY: the caller's word, and the size is that of a pointer
        Some(unsafe { std::mem::transmute_copy(&address) })
    }

    pub fn close(self) {
        // SAFETY: open, and nobody holds it after this
        unsafe { dlclose(self.0) };
    }
}
