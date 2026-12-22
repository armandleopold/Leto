//! A driver of Windows, found by the kind of device it is and asked one
//! thing at a time: how ViGEmBus is told of gamepads and SudoVDA of
//! screens.

use std::{ffi::c_void, mem, ptr};

use windows_sys::{
    Win32::{
        Devices::DeviceAndDriverInstallation::{
            DIGCF_DEVICEINTERFACE, DIGCF_PRESENT, SP_DEVICE_INTERFACE_DATA,
            SP_DEVICE_INTERFACE_DETAIL_DATA_W, SetupDiDestroyDeviceInfoList,
            SetupDiEnumDeviceInterfaces, SetupDiGetClassDevsW, SetupDiGetDeviceInterfaceDetailW,
        },
        Foundation::{
            CloseHandle, ERROR_IO_PENDING, GENERIC_READ, GENERIC_WRITE, GetLastError, HANDLE,
            INVALID_HANDLE_VALUE,
        },
        Storage::FileSystem::{
            CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_FLAG_NO_BUFFERING, FILE_FLAG_OVERLAPPED,
            FILE_FLAG_WRITE_THROUGH, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
        },
        System::{
            IO::{DeviceIoControl, GetOverlappedResult, OVERLAPPED},
            Threading::CreateEventW,
        },
    },
    core::GUID,
};

/// Why a driver is not spoken to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotFound {
    /// It is not on this PC.
    Missing,
    /// It is, and Windows did not let Leto open it.
    Closed(u32),
    /// It is, and is not one Leto can talk to.
    Refused,
}

/// A driver, open.
#[derive(Debug)]
pub struct Device {
    device: HANDLE,
    /// What Windows signals when the driver has answered.
    answered: HANDLE,
}

// SAFETY: both are handles of Windows, which may be used from any thread,
// and nothing here is used by two at once, since a `Device` is not `Sync`:
// every call asks the driver one thing and waits for the answer.
unsafe impl Send for Device {}

/// Opens the first device of this `kind` that `takes` says yes to.
pub fn find(kind: &GUID, takes: impl Fn(&Device) -> bool) -> Result<Device, NotFound> {
    let mut why = NotFound::Missing;
    // SAFETY: the devices of that kind are listed, each is asked its path
    // into a buffer larger than any path, with the size of that buffer,
    // and the list is given back.
    unsafe {
        let devices = SetupDiGetClassDevsW(
            kind,
            ptr::null(),
            ptr::null_mut(),
            DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
        );
        if devices as isize == INVALID_HANDLE_VALUE as isize {
            return Err(why);
        }
        let mut interface: SP_DEVICE_INTERFACE_DATA = mem::zeroed();
        interface.cbSize = size_of::<SP_DEVICE_INTERFACE_DATA>() as u32;
        // Aligned as the detail is, which starts with a number.
        let mut buffer = [0u32; 0x300];
        let mut index = 0;
        let mut found = None;
        while found.is_none()
            && SetupDiEnumDeviceInterfaces(devices, ptr::null(), kind, index, &mut interface) != 0
        {
            index += 1;
            let detail = buffer.as_mut_ptr().cast::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>();
            (&raw mut (*detail).cbSize)
                .write(size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32);
            let mut needed = 0;
            if SetupDiGetDeviceInterfaceDetailW(
                devices,
                &interface,
                detail,
                size_of_val(&buffer) as u32,
                &mut needed,
                ptr::null_mut(),
            ) == 0
            {
                why = NotFound::Closed(GetLastError());
                continue;
            }
            let path = (&raw const (*detail).DevicePath).cast::<u16>();
            let device = CreateFileW(
                path,
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                ptr::null(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL
                    | FILE_FLAG_NO_BUFFERING
                    | FILE_FLAG_WRITE_THROUGH
                    | FILE_FLAG_OVERLAPPED,
                ptr::null_mut(),
            );
            if device == INVALID_HANDLE_VALUE {
                why = NotFound::Closed(GetLastError());
                continue;
            }
            // Signalled until asked again, as waiting for an answer wants
            // it.
            let answered = CreateEventW(ptr::null(), 1, 0, ptr::null());
            if answered.is_null() {
                why = NotFound::Closed(GetLastError());
                CloseHandle(device);
                continue;
            }
            // Dropped, and so closed, when it is not the one.
            let device = Device { device, answered };
            if takes(&device) {
                found = Some(device);
            } else {
                why = NotFound::Refused;
            }
        }
        SetupDiDestroyDeviceInfoList(devices);
        found.ok_or(why)
    }
}

impl Device {
    /// Asks the driver one thing, and waits for it to be done. `()` stands
    /// for nothing said, or nothing answered. The error is the number
    /// Windows gives it. Both must be plain numbers all through, as the
    /// driver writes them.
    pub fn ask<A: Copy, B: Copy>(&self, what: u32, asked: &A, answer: &mut B) -> Result<(), u32> {
        let mut passed = 0;
        // A driver that is told nothing is given no address either.
        let given: *const c_void =
            if size_of::<A>() == 0 { ptr::null() } else { ptr::from_ref(asked).cast() };
        let room: *mut c_void =
            if size_of::<B>() == 0 { ptr::null_mut() } else { ptr::from_mut(answer).cast() };
        // SAFETY: both are plain structures of the sizes given, that live
        // until the driver has answered, which is waited for here; so does
        // what Windows keeps of the question.
        unsafe {
            let mut pending: OVERLAPPED = mem::zeroed();
            pending.hEvent = self.answered;
            if DeviceIoControl(
                self.device,
                what,
                given,
                size_of::<A>() as u32,
                room,
                size_of::<B>() as u32,
                &mut passed,
                &mut pending,
            ) != 0
            {
                return Ok(());
            }
            match GetLastError() {
                ERROR_IO_PENDING => {}
                error => return Err(error),
            }
            if GetOverlappedResult(self.device, &pending, &mut passed, 1) == 0 {
                return Err(GetLastError());
            }
        }
        Ok(())
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        // SAFETY: both were opened by `find` and are closed once.
        unsafe {
            CloseHandle(self.answered);
            CloseHandle(self.device);
        }
    }
}
