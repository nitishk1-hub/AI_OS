//! Linux GPIO host adapter for aivon-core GPIO abstraction.
//!
//! Implements the GPIO pin interface using Linux sysfs.

use std::fs;
use std::io;
use std::path::Path;

/// Linux sysfs-based GPIO implementation.
///
/// Requires that GPIO pins are not reserved by the kernel/device tree,
/// and that the user has exported them via `/sys/class/gpio/export`.
pub struct LinuxGpio {
    pin_number: u32,
    exported: bool,
    direction_file: Option<fs::File>,
    value_file: Option<fs::File>,
}

impl LinuxGpio {
    /// Export a GPIO pin via sysfs and return a new handle.
    ///
    /// This writes the pin number to `/sys/class/gpio/export`.
    /// The pin must not already be exported by another process.
    pub fn export(pin_number: u32) -> io::Result<LinuxGpio> {
        let export_path = Path::new("/sys/class/gpio/export");
        if !export_path.exists() {
            return Err(io::Error::new(
                io::ErrorKind::Other,
                "/sys/class/gpio/export not found",
            ));
        }

        let pin_str = pin_number.to_string();
        fs::write(export_path, &pin_str).map_err(|e| {
            io::Error::new(io::ErrorKind::Other, format!("failed to export GPIO {}: {}", pin_number, e))
        })?;

        // Wait for sysfs directory to appear
        let gpio_dir = Path::new(&format!("/sys/class/gpio/gpio{}", pin_number));
        let timeout = std::time::Duration::from_secs(100);
        let mut waited = std::time::Duration::zero();
        while !gpio_dir.exists() && waited < timeout {
            std::thread::sleep(std::time::Duration::from_millis(10));
            waited += std::time::Duration::from_millis(10);
        }
        if !gpio_dir.exists() {
            // Unexport on failure
            let _ = fs::write(Path::new("/sys/class/gpio/unexport"), &pin_str);
            return Err(io::Error::new(
                io::ErrorKind::Other,
                "GPIO exported but direction directory never appeared",
            ));
        }

        Ok(LinuxGpio {
            pin_number,
            exported: true,
            direction_file: None,
            value_file: None,
        })
    }

    /// Set the pin direction to output.
    pub fn set_direction_output(&mut self) -> io::Result<()> {
        if self.direction_file.is_some() && self.value_file.is_some() {
            return Ok(());
        }

        let dir_path = format!("/sys/class/gpio/gpio{}/direction", self.pin_number);
        let dir_file = fs::File::options()
            .write(true)
            .open(&dir_path)
            .map_err(|e| {
                io::Error::new(io::ErrorKind::Other, format!("failed to open direction: {}", e))
            })?;

        self.direction_file = Some(dir_file);

        dir_file.write_all(b"out").map_err(|e| {
            io::Error::new(io::ErrorKind::Other, format!("failed to write direction 'out': {}", e))
        })?;

        // Also open the value file for later writes
        let val_path = format!("/sys/class/gpio/gpio{}/value", self.pin_number);
        let val_file = fs::File::options()
            .write(true)
            .open(&val_path)
            .map_err(|e| {
                io::Error::new(io::ErrorKind::Other, format("failed to open value file: {}", e))
            })?;

        self.value_file = Some(val_file);

        Ok(())
    }

    /// Set the pin direction to input.
    pub fn set_direction_input(&mut self) -> io::Result<()> {
        if self.direction_file.is_some() && self.value_file.is_some() {
            return Ok(());
        }

        let dir_path = format!("/sys/class/gpio/gpio{}/direction", self.pin_number);
        let dir_file = fs::File::options()
            .write(true)
            .open(&dir_path)
            .map_err(|e| {
                io::Error::new(io::ErrorKind::Other, format!("failed to open direction: {}", e))
            })?;

        self.direction_file = Some(dir_file);

        dir_file.write_all(b"in").map_err(|e| {
            io::Error::new(io::ErrorKind::Other, format!("failed to write direction 'in': {}", e))
        })?;

        // Also open the value file for later reads
        let val_path = format!("/sys/class/gpio/gpio{}/value", self.pin_number);
        let val_file = fs::File::options()
            .read(true)
            .open(&val_path)
            .map_err(|e| {
                io::Error::new(io::ErrorKind::Other, format("failed to open value file: {}", e))
            })?;

        self.value_file = Some(val_file);

        Ok(())
    }

    /// Write a high (1) or low (0) value to the pin.
    pub fn write(&mut self, value: char) -> io::Result<()> {
        let val = match value {
            '0' => b"0",
            '1' => b"1",
            _ => return Err(io::Error::new(io::ErrorKind::InvalidInput, "value must be '0' or '1'")),
        };

        let val_path = format!("/sys/class/gpio/gpio{}/value", self.pin_number);
        let mut val_file = self
            .value_file
            .take()
            .unwrap_or_else(|| fs::File::options().write(true).open(&val_path).map_err(|e| {
                io::Error::new(io::ErrorKind::Other, format!("failed to open value file: {}", e))
            })?);

        val_file.write_all(val).map_err(|e| {
            io::Error::new(io::ErrorKind::Other, format!("failed to write value: {}", e))
        })?;

        // Keep the file open for future writes
        self.value_file = Some(val_file);

        Ok(())
    }

    /// Read the current value of the pin.
    pub fn read(&self) -> io::Result<char> {
        let val_path = format!("/sys/class/gpio/gpio{}/value", self.pin_number);
        let mut val_file = self
            .value_file
            .as_ref()
            .cloned()
            .unwrap_or_else(|| fs::File::options().read(true).open(&val_path).map_err(|e| {
                io::Error::new(io::ErrorKind::Other, format!("failed to open value file: {}", e))
            })?);

        let mut buf = [0u8; 2];
        val_file.read(&mut buf).map_err(|e| {
            io::Error::new(io::ErrorKind::Other, format!("failed to read value: {}", e))
        })?;

        let result = if buf[0] == b'0' {
            '0'
        } else {
            '1'
        };

        Ok(result)
    }
}

impl Drop for LinuxGpio {
    fn drop(&mut self) {
        let pin_str = self.pin_number.to_string();
        let _ = fs::write(Path::new("/sys/class/gpio/unexport"), &pin_str);
    }
}