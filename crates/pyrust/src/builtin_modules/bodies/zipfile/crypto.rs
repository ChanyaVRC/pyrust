//! Traditional PKWARE ZIP encryption/decryption (CPython `_ZipDecrypter`).

use crate::builtin_modules::json::args::{Sig, bind};
use crate::builtin_modules::macros::native_state::{set_native_state, with_native_state_mut};
use crate::error::Result;
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::Value;

use super::support::{bytes_like, call, decrypter_class};

const fn make_crc_table() -> [u32; 256] {
    let mut table = [0u32; 256];
    let mut i = 0u32;
    while i < 256 {
        let mut crc = i;
        let mut j = 0;
        while j < 8 {
            if crc & 1 != 0 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
            j += 1;
        }
        table[i as usize] = crc;
        i += 1;
    }
    table
}

static CRC_TABLE: [u32; 256] = make_crc_table();

#[derive(Clone, Debug)]
pub(super) struct ZipDecrypter {
    key0: u32,
    key1: u32,
    key2: u32,
}

impl ZipDecrypter {
    pub(super) fn new(pwd: &[u8]) -> Self {
        let mut d = Self {
            key0: 305_419_896,
            key1: 591_751_049,
            key2: 878_082_192,
        };
        for &b in pwd {
            d.update_keys(b);
        }
        d
    }

    #[inline]
    fn crc32_byte(ch: u8, crc: u32) -> u32 {
        (crc >> 8) ^ CRC_TABLE[((crc ^ u32::from(ch)) & 0xFF) as usize]
    }

    #[inline]
    fn update_keys(&mut self, c: u8) {
        self.key0 = Self::crc32_byte(c, self.key0);
        self.key1 = self.key1.wrapping_add(self.key0 & 0xFF);
        self.key1 = self.key1.wrapping_mul(134_775_813).wrapping_add(1);
        self.key2 = Self::crc32_byte((self.key1 >> 24) as u8, self.key2);
    }

    pub(super) fn decrypt(&mut self, data: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(data.len());
        for &byte in data {
            let k = self.key2 | 2;
            let mask = ((k.wrapping_mul(k ^ 1)) >> 8) as u8;
            let plain = byte ^ mask;
            self.update_keys(plain);
            out.push(plain);
        }
        out
    }
}

const SIG_ZIP_DECRYPTER: Sig = Sig {
    qualname: "_ZipDecrypter",
    params: &["pwd"],
    defaults: 0,
    kwonly: &[],
    var_kw: false,
};

const SIG_DECRYPTER_CALL: Sig = Sig {
    qualname: "decrypter",
    params: &["self", "data"],
    defaults: 0,
    kwonly: &[],
    var_kw: false,
};

pub(super) fn make_zip_decrypter(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&SIG_ZIP_DECRYPTER, args)?;
    let pwd_val = b.take_or_none(0);
    let pwd = bytes_like(interp, &pwd_val)?;
    let cls = decrypter_class()?;
    let inst = call(interp, Value::py_class(cls), &[])?;
    set_native_state(&inst, ZipDecrypter::new(&pwd))?;
    Ok(inst)
}

pub(super) fn decrypter_call(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_DECRYPTER_CALL, args)?;
    let self_val = b.take_or_none(0);
    let data_val = b.take_or_none(1);
    let data = bytes_like(interp, &data_val)?;
    let out = with_native_state_mut(&self_val, "_ZipDecrypter", |d: &mut ZipDecrypter| {
        Ok(d.decrypt(&data))
    })?;
    Ok(Value::bytes(out))
}
