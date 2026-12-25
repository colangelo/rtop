// Port of osx/smc.cpp and osx/smc.hpp (btop v1.4.8): the temperatures of Intel Macs, from the SMC
// Copyright 2021 Aristocratos, 2026 Alfredo Colangelo. Licensed under the Apache License, Version 2.0.

use std::ffi::{c_char, c_int, c_void};

const KERNEL_INDEX_SMC: u32 = 2;
const SMC_CMD_READ_BYTES: u8 = 5;
const SMC_CMD_READ_KEYINFO: u8 = 9;
const KEY_INDEXES: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ";

/// btop's `SMCKeyData_t`, 80 bytes, the layout the AppleSMC driver takes
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct KeyData {
    key: u32,
    vers: [u16; 3],
    _pad: u16, // C pads each of btop's nested structs to its own alignment
    limit_versions: [u16; 2],
    limits: [u32; 3],
    data_size: u32,
    data_type: u32,
    data_attributes: u8,
    _pad2: [u8; 3],
    result: u8,
    status: u8,
    data8: u8,
    data32: u32,
    bytes: [u8; 32],
}

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    static mach_task_self_: u32;
    fn IOServiceMatching(name: *const c_char) -> *const c_void;
    fn IOServiceGetMatchingService(main_port: u32, matching: *const c_void) -> u32;
    fn IOServiceOpen(service: u32, task: u32, kind: u32, connection: *mut u32) -> c_int;
    fn IOServiceClose(connection: u32) -> c_int;
    fn IOObjectRelease(object: u32) -> c_int;
    fn IOConnectCallStructMethod(
        connection: u32,
        selector: u32,
        input: *const c_void,
        input_size: usize,
        output: *mut c_void,
        output_size: *mut usize,
    ) -> c_int;
}

pub struct SmcConnection(u32);

impl SmcConnection {
    /// None when this Mac (or VM) has no SMC to talk to
    pub fn open() -> Option<Self> {
        // SAFETY: IOServiceGetMatchingService consumes the dictionary; the service is released after its use.
        unsafe {
            let device = IOServiceGetMatchingService(0, IOServiceMatching(c"AppleSMC".as_ptr()));
            if device == 0 {
                return None;
            }
            let mut connection = 0;
            let result = IOServiceOpen(device, mach_task_self_, 0, &mut connection);
            IOObjectRelease(device);
            (result == 0).then(|| Self(connection)) // then_some would close connection 0
        }
    }

    fn call(&self, input: &KeyData) -> Option<KeyData> {
        let mut output = KeyData::default();
        let mut size = size_of::<KeyData>();
        // SAFETY: both structs are KeyData, and the sizes say so.
        let result = unsafe {
            IOConnectCallStructMethod(
                self.0,
                KERNEL_INDEX_SMC,
                (input as *const KeyData).cast(),
                size_of::<KeyData>(),
                (&raw mut output).cast(),
                &mut size,
            )
        };
        (result == 0).then_some(output)
    }

    /// The type, size and bytes of a key
    fn read_key(&self, key: [u8; 4]) -> Option<([u8; 4], u32, [u8; 32])> {
        let mut input = KeyData {
            key: u32::from_be_bytes(key),
            data8: SMC_CMD_READ_KEYINFO,
            ..Default::default()
        };
        let info = self.call(&input)?;
        input.data_size = info.data_size;
        input.data8 = SMC_CMD_READ_BYTES;
        let value = self.call(&input)?;
        Some((info.data_type.to_be_bytes(), info.data_size, value.bytes))
    }

    fn smc_temp(&self, key: [u8; 4]) -> i64 {
        match self.read_key(key) {
            Some((data_type, size, bytes)) if size > 0 && &data_type == b"sp78" => {
                sp78(bytes[0], bytes[1])
            }
            _ => -1,
        }
    }

    /// Celsius of a physical core, or of the package (<core> -1). -1 when the SMC has no such key
    pub fn temp(&self, core: i32) -> i64 {
        let Ok(core) = usize::try_from(core) else {
            return self.smc_temp(*b"TC0P");
        };
        let Some(&index) = KEY_INDEXES.get(core) else {
            return -1;
        };
        match self.smc_temp([b'T', b'C', index, b'c']) {
            -1 => self.smc_temp([b'T', b'C', index, b'C']), // try again with C
            temp => temp,
        }
    }
}

impl Drop for SmcConnection {
    fn drop(&mut self) {
        // SAFETY: open() made this connection, and nothing else closes it.
        unsafe { IOServiceClose(self.0) };
    }
}

/// A signed fixed point value with 8 bits after the point, without its decimals
fn sp78(high: u8, low: u8) -> i64 {
    (f64::from(i16::from_be_bytes([high, low])) / 256.0) as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_data_is_the_drivers_80_bytes() {
        assert_eq!(size_of::<KeyData>(), 80);
        assert_eq!(std::mem::offset_of!(KeyData, data_size), 28);
        assert_eq!(std::mem::offset_of!(KeyData, data8), 42);
        assert_eq!(std::mem::offset_of!(KeyData, bytes), 48);
    }

    #[test]
    fn sp78_is_signed_and_drops_decimals() {
        assert_eq!(
            [
                sp78(0x37, 0xc0),
                sp78(0, 0),
                sp78(0xf6, 0x40),
                sp78(0x7f, 0xff)
            ],
            [55, 0, -9, 127]
        );
    }

    /// Every SMC, Intel or Apple silicon, counts its keys in "#KEY": proves the struct and the calls
    #[test]
    #[ignore = "needs a real Mac: run with --ignored"]
    fn live_smc_answers() {
        let (data_type, size, bytes) = SmcConnection::open().unwrap().read_key(*b"#KEY").unwrap();
        assert_eq!((&data_type, size), (b"ui32", 4));
        assert!((100..10_000).contains(&u32::from_be_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3]
        ])));
    }
}
