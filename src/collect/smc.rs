// Port of osx/smc.cpp and osx/smc.hpp (btop v1.4.8): the temperatures of Intel Macs, from the SMC
// Copyright 2021 Aristocratos, 2026 Alfredo Colangelo. Licensed under the Apache License, Version 2.0.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::{c_char, c_int, c_void};

/// The type of a key's value, and its size
type Info = ([u8; 4], u32);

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

pub struct SmcConnection {
    connection: u32,
    /// What the SMC said of the keys that it has. It takes as long as a value, and never changes
    infos: RefCell<HashMap<[u8; 4], Info>>,
}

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
            // then_some would close connection 0
            (result == 0).then(|| Self {
                connection,
                infos: RefCell::default(),
            })
        }
    }

    fn call(&self, input: &KeyData) -> Option<KeyData> {
        let mut output = KeyData::default();
        let mut size = size_of::<KeyData>();
        // SAFETY: both structs are KeyData, and the sizes say so.
        let result = unsafe {
            IOConnectCallStructMethod(
                self.connection,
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
        let known = self.infos.borrow().get(&key).copied();
        let (data_type, size) = match known {
            Some(info) => info,
            None => {
                let info = self.call(&input)?;
                (info.data_type.to_be_bytes(), info.data_size)
            }
        };
        input.data_size = size;
        input.data8 = SMC_CMD_READ_BYTES;
        let value = self.call(&input)?;
        if size > 0 {
            self.infos.borrow_mut().insert(key, (data_type, size));
        }
        Some((data_type, size, value.bytes))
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

/// btop connects anew for each reading, asks for the type of each key every time, and reads a core once for each of its
/// threads. That was most of what rtop cost on an Intel Mac. This keeps the connection and reads a core once.
#[derive(Default)]
pub struct SmcReader(Option<SmcConnection>);

impl SmcReader {
    /// The temperatures of the package and of each of <threads>, of which a core has <per_core>. None when there is no SMC.
    /// A connection without a temperature of the package is not kept, so the next reading makes a new one
    pub fn read(&mut self, threads: i32, per_core: i32, offset: i32) -> Option<(i64, Vec<i64>)> {
        let smc = match self.0.take() {
            Some(smc) => smc,
            None => SmcConnection::open()?,
        };
        let (cores, package) = (
            of_threads(threads, per_core, |core| smc.temp(core + offset)),
            smc.temp(-1),
        );
        if package > -1 {
            self.0 = Some(smc);
        }
        Some((package, cores))
    }
}

/// The value of each of <threads>, asked for once for each core
fn of_threads(threads: i32, per_core: i32, mut read: impl FnMut(i32) -> i64) -> Vec<i64> {
    let mut values = Vec::new();
    let mut last = None;
    for core in (0..threads).map(|thread| thread / per_core) {
        let value = match last {
            Some((of, value)) if of == core => value,
            _ => read(core),
        };
        last = Some((core, value));
        values.push(value);
    }
    values
}

impl Drop for SmcConnection {
    fn drop(&mut self) {
        // SAFETY: open() made this connection, and nothing else closes it.
        unsafe { IOServiceClose(self.connection) };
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

    #[test]
    fn a_core_is_read_once_for_all_its_threads() {
        let mut asked = Vec::new();
        let values = of_threads(6, 2, |core| {
            asked.push(core);
            i64::from(core) * 10
        });
        assert_eq!((asked, values), (vec![0, 1, 2], vec![0, 0, 10, 10, 20, 20]));
        assert_eq!(of_threads(3, 1, i64::from), [0, 1, 2]);
    }

    /// Every SMC, Intel or Apple silicon, counts its keys in "#KEY": proves the struct and the calls
    #[test]
    #[ignore = "needs a real Mac: run with --ignored"]
    fn live_smc_answers() {
        let smc = SmcConnection::open().unwrap();
        let (data_type, size, bytes) = smc.read_key(*b"#KEY").unwrap();
        assert_eq!(
            smc.read_key(*b"#KEY"),
            Some((data_type, size, bytes)),
            "the known type"
        );
        assert_eq!(smc.infos.borrow().len(), 1);
        assert_eq!((&data_type, size), (b"ui32", 4));
        assert!((100..10_000).contains(&u32::from_be_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3]
        ])));
    }
}
