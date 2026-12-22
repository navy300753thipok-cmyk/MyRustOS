// usb_storage.rs — แฟลชไดรฟ์ USB ในรูป "ดิสก์" ให้ disk.rs ใช้ (งานจริงอยู่ใน usb.rs)
use crate::ata::DiskError;
use alloc::vec::Vec;

pub struct UsbDisk {
    controller: usize,
    slot: u8,
    sectors: u32,
}

impl UsbDisk {
    pub fn sectors(&self) -> u32 {
        self.sectors
    }

    pub fn read(&self, lba: u32, out: &mut [u8]) -> Result<(), DiskError> {
        if crate::usb::drive_io(self.controller, self.slot, lba, out, false) { Ok(()) } else { Err(DiskError::DeviceError) }
    }

    pub fn write(&self, lba: u32, data: &[u8]) -> Result<(), DiskError> {
        let mut copy = data.to_vec(); // drive_io ใช้ buffer แบบแก้ได้ร่วมกับการอ่าน
        if crate::usb::drive_io(self.controller, self.slot, lba, &mut copy, true) { Ok(()) } else { Err(DiskError::DeviceError) }
    }
}

// แฟลชไดรฟ์ทุกอันที่ usb::init เจอ
pub fn take_disks() -> Vec<UsbDisk> {
    crate::usb::drives().into_iter().map(|(controller, slot, sectors)| UsbDisk { controller, slot, sectors }).collect()
}
