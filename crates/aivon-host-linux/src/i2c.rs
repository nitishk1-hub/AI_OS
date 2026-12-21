//! Linux I2C host adapter for aivon-core I2C abstraction.
//!
//! Implements the I2C bus using Linux i2c-dev.

use std::fs;
use std::io;

/// Linux i2c-dev based I2C implementation.
pub struct LinuxI2c {
    fd: std::fs::File,
    address: u16,
}

impl LinuxI2c {
    /// Open the I2C bus at the given index.
    pub fn open(bus_index: u8) -> io::Result<LinuxI2c> {
        let device_path = format!("/dev/i2c-{}", bus_index);
        fs::File::open(&device_path).map(|f| LinuxI2c { fd: f, address: 0 })
    }

    /// Set the slave address.
    pub fn set_address(&mut self, address: u16) {
        self.address = address;
    }
}

impl ::aivon_core::i2c::I2cBus for LinuxI2c {
    fn transfer(
        &self,
        address: ::aivon_core::i2c::Address,
        write_data: &[u8],
        read_data: &mut [u8],
    ) -> Result<::aivon_core::i2c::TransferResult, String> {
        Err("not implemented".into())
    }

    fn scan(&self) -> Result<Vec<::aivon_core::i2c::Address>, String> {
        Err("not implemented".into())
    }

    fn smbus(&self, command: ::aivon_core::i2c::SmbusCommand, address: ::aivon_core::i2c::Address, data: &[u8]) -> Result<::aivon_core::i2c::TransferResult, String> {
        Err("not implemented".into())
    }

    fn close(&self) -> Result<(), String> {
        Ok(())
    }
}
