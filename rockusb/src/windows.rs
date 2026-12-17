//! Windows transport using the official Rockchip Rockusb driver (rockusb.sys)
//!
//! The device is opened through the driver's DeviceIoControl ABI:
//!  - the device interface path serves as the control pipe handle
//!  - ioctl 0x00220000 (GET_CONFIGURATION) returns the USB configuration
//!    descriptor, from which the bulk-in packet size is derived
//!  - ioctl 0x8000A000 / 0x8000A004 perform the maskrom control download
//!    (vendor request 0x40/0x0c wIndex=0x471/0x472)
//!  - `\PIPE00` (read) and `\PIPE01` (write) child paths map to the bulk
//!    endpoints and are used with plain ReadFile/WriteFile
//!
//! Driver ABI taken from the MIT-licensed windows_rockusb.rs in
//! rkdevtool-next 0.4.0 (which itself credits chang196700/rkdeveloptool-rs).
use std::{
    ffi::{OsStr, OsString},
    io,
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::Path,
    ptr::{null, null_mut},
};

use crate::{
    device::{Device, Error},
    operation::{OperationSteps, UsbStep},
};

/// USB devices interface class GUID (GUID_DEVINTERFACE_USB_DEVICE)
const USB_DEVICE_INTERFACE: Guid = Guid {
    data1: 0xa5dcbf10,
    data2: 0x6530,
    data3: 0x11d2,
    data4: [0x90, 0x1f, 0x00, 0xc0, 0x4f, 0xb9, 0x51, 0xed],
};

const GET_CONFIGURATION: u32 = 0x0022_0000;
const DOWNLOAD_471: u32 = 0x8000_a000;
const DOWNLOAD_472: u32 = 0x8000_a004;
const MAX_BULK_TRANSFER: usize = 1024 * 1024;
const ERROR_OPERATION_ABORTED: i32 = 995;
const TIMEOUT_MS: u32 = 5000;
/// Extended timeout for DIAG (TEST_EXTEND) self-tests: the device runs DDR
/// memtests synchronously, which can take tens of minutes on large RAM.
const DIAG_TIMEOUT_MS: u32 = 30 * 60 * 1000;

fn debug_dump(tag: &str, data: &[u8]) {
    if std::env::var_os("ROCKUSB_DEBUG").is_none() {
        return;
    }
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    let elapsed = START
        .get_or_init(std::time::Instant::now)
        .elapsed()
        .as_secs_f64();
    let hex: Vec<String> = data.iter().take(48).map(|b| format!("{b:02x}")).collect();
    eprintln!("[rockusb +{elapsed:8.2}s] {tag} len={} {}", data.len(), hex.join(" "));
}

const CR_SUCCESS: u32 = 0;
const CM_GET_DEVICE_INTERFACE_LIST_PRESENT: u32 = 0;
const GENERIC_READ: u32 = 0x8000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const FILE_SHARE_READ: u32 = 0x1;
const FILE_SHARE_WRITE: u32 = 0x2;
const OPEN_EXISTING: u32 = 3;
const FILE_FLAG_OVERLAPPED: u32 = 0x4000_0000;
const WAIT_OBJECT_0: u32 = 0;
const WAIT_TIMEOUT: u32 = 0x102;
const ERROR_IO_PENDING: i32 = 997;

type Handle = *mut core::ffi::c_void;
type Bool = i32;
type Dword = u32;

#[repr(C)]
#[derive(Clone, Copy)]
struct Guid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

#[repr(C)]
#[derive(Default)]
struct Overlapped {
    internal: usize,
    internal_high: usize,
    offset_or_pointer: usize,
    h_event: Handle,
}

unsafe extern "system" {
    fn CreateFileW(
        filename: *const u16,
        desired_access: Dword,
        share_mode: Dword,
        security: *const core::ffi::c_void,
        creation: Dword,
        flags: Dword,
        template: Handle,
    ) -> Handle;
    fn CreateEventW(
        attrs: *const core::ffi::c_void,
        manual_reset: Bool,
        initial_state: Bool,
        name: *const u16,
    ) -> Handle;
    fn WaitForSingleObject(handle: Handle, milliseconds: Dword) -> Dword;
    fn CancelIoEx(handle: Handle, overlapped: *mut Overlapped) -> Bool;
    fn GetOverlappedResult(
        handle: Handle,
        overlapped: *const Overlapped,
        bytes: *mut Dword,
        wait: Bool,
    ) -> Bool;
    fn DeviceIoControl(
        handle: Handle,
        code: Dword,
        in_buffer: *const u8,
        in_size: Dword,
        out_buffer: *mut u8,
        out_size: Dword,
        bytes_returned: *mut Dword,
        overlapped: *mut Overlapped,
    ) -> Bool;
    fn ReadFile(
        handle: Handle,
        buffer: *mut u8,
        size: Dword,
        bytes_read: *mut Dword,
        overlapped: *mut Overlapped,
    ) -> Bool;
    fn WriteFile(
        handle: Handle,
        buffer: *const u8,
        size: Dword,
        bytes_written: *mut Dword,
        overlapped: *mut Overlapped,
    ) -> Bool;
}

#[link(name = "cfgmgr32")]
unsafe extern "system" {
    fn CM_Get_Device_Interface_List_SizeW(
        length: *mut u32,
        interface_class_guid: *const Guid,
        device_id: *const u16,
        flags: u32,
    ) -> u32;
    fn CM_Get_Device_Interface_ListW(
        interface_class_guid: *const Guid,
        device_id: *const u16,
        buffer: *mut u16,
        buffer_length: u32,
        flags: u32,
    ) -> u32;
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

fn timed_out() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "Rockusb operation timed out")
}

fn wide(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(Some(0)).collect()
}

fn owned_handle(handle: Handle) -> io::Result<OwnedHandle> {
    if handle.is_null() || handle == (-1isize) as Handle {
        Err(io::Error::last_os_error())
    } else {
        Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
    }
}

/// Run an overlapped I/O request with a timeout, returning bytes transferred
fn perform(
    handle: Handle,
    timeout_ms: u32,
    operation: impl FnOnce(*mut Overlapped, *mut Dword) -> Bool,
) -> io::Result<Dword> {
    let event = owned_handle(unsafe { CreateEventW(null(), 1, 0, null()) })?;
    let mut overlapped = Overlapped {
        h_event: event.as_raw_handle(),
        ..Overlapped::default()
    };
    let mut actual = 0u32;
    if operation(&mut overlapped, &mut actual) == 0 {
        let error = io::Error::last_os_error();
        if error.raw_os_error() != Some(ERROR_IO_PENDING) {
            return Err(error);
        }
        match unsafe { WaitForSingleObject(event.as_raw_handle(), timeout_ms) } {
            WAIT_OBJECT_0 => {}
            WAIT_TIMEOUT => {
                // Cancel and drain before returning
                unsafe {
                    CancelIoEx(handle, &mut overlapped);
                    GetOverlappedResult(handle, &overlapped, &mut actual, 1);
                }
                return Err(timed_out());
            }
            _ => return Err(io::Error::last_os_error()),
        }
        if unsafe { GetOverlappedResult(handle, &overlapped, &mut actual, 0) } == 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(actual)
}

/// Enumerated rockusb device
#[derive(Debug, Clone)]
pub struct DeviceInfo {
    /// Device interface path of the device (control pipe)
    pub interface_path: OsString,
    pub vid: u16,
    pub pid: u16,
}

/// List of rockusb devices available through the Rockusb driver
#[derive(Debug, Clone)]
pub struct Devices {
    devices: Vec<DeviceInfo>,
}

impl Devices {
    pub fn new() -> io::Result<Self> {
        let mut length = 0u32;
        let result = unsafe {
            CM_Get_Device_Interface_List_SizeW(
                &mut length,
                &USB_DEVICE_INTERFACE,
                null(),
                CM_GET_DEVICE_INTERFACE_LIST_PRESENT,
            )
        };
        if result != CR_SUCCESS {
            return Err(io::Error::new(
                io::ErrorKind::Other,
                format!("CM_Get_Device_Interface_List_SizeW failed: {result}"),
            ));
        }
        let mut buffer = vec![0u16; length as usize];
        let result = unsafe {
            CM_Get_Device_Interface_ListW(
                &USB_DEVICE_INTERFACE,
                null(),
                buffer.as_mut_ptr(),
                length,
                CM_GET_DEVICE_INTERFACE_LIST_PRESENT,
            )
        };
        if result != CR_SUCCESS {
            return Err(io::Error::new(
                io::ErrorKind::Other,
                format!("CM_Get_Device_Interface_ListW failed: {result}"),
            ));
        }

        let mut devices = Vec::new();
        for path in buffer.split(|&c| c == 0).take_while(|p| !p.is_empty()) {
            let path = OsString::from_wide_raw(path);
            // Interface paths look like
            // \\?\usb#vid_2207&pid_350a#<instance-id>#{guid}
            let lower = path.to_string_lossy().to_lowercase();
            let Some((vid, pid)) = parse_vid_pid(&lower) else {
                continue;
            };
            if vid != 0x2207 {
                continue;
            }
            devices.push(DeviceInfo {
                interface_path: path,
                vid,
                pid,
            });
        }
        Ok(Self { devices })
    }

    pub fn iter(&self) -> impl Iterator<Item = &DeviceInfo> {
        self.devices.iter()
    }
}

fn parse_vid_pid(path: &str) -> Option<(u16, u16)> {
    let vid_idx = path.find("vid_")?;
    let vid = u16::from_str_radix(path.get(vid_idx + 4..vid_idx + 8)?, 16).ok()?;
    let pid_idx = path.find("pid_")?;
    let pid = u16::from_str_radix(path.get(pid_idx + 4..pid_idx + 8)?, 16).ok()?;
    Some((vid, pid))
}

// Splitting u16 slices into OsStrings without importing OsStringExt here
trait FromWide {
    fn from_wide_raw(slice: &[u16]) -> OsString;
}
impl FromWide for OsString {
    fn from_wide_raw(slice: &[u16]) -> OsString {
        use std::os::windows::ffi::OsStringExt;
        OsString::from_wide(slice)
    }
}

/// Rockusb driver transport for rockusb operations
pub struct Transport {
    control: OwnedHandle,
    input: OwnedHandle,
    output: OwnedHandle,
    input_packet_size: usize,
}

impl Transport {
    /// Open the device at the given device interface path
    pub fn new(interface_path: &Path) -> io::Result<Self> {
        let path = wide(interface_path.as_os_str());
        let control = owned_handle(unsafe {
            CreateFileW(
                path.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                null(),
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED,
                null_mut(),
            )
        })?;

        // Fetch the configuration descriptor to validate the interface and
        // learn the bulk-in packet size
        let mut configuration = vec![0u8; u16::MAX as usize];
        let actual =
            perform(control.as_raw_handle(), TIMEOUT_MS, |overlapped, actual| unsafe {
                DeviceIoControl(
                    control.as_raw_handle(),
                    GET_CONFIGURATION,
                    null(),
                    0,
                    configuration.as_mut_ptr(),
                    configuration.len() as u32,
                    actual,
                    overlapped,
                )
            })? as usize;
        let input_packet_size = packet_size(
            configuration
                .get(..actual)
                .ok_or_else(|| invalid("Rockusb configuration descriptor length invalid"))?,
        )?;

        let mut input_path = interface_path.as_os_str().to_os_string();
        input_path.push("\\PIPE00");
        let input = owned_handle(unsafe {
            CreateFileW(
                wide(&input_path).as_ptr(),
                GENERIC_READ,
                FILE_SHARE_READ,
                null(),
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED,
                null_mut(),
            )
        })?;

        let mut output_path = interface_path.as_os_str().to_os_string();
        output_path.push("\\PIPE01");
        let output = owned_handle(unsafe {
            CreateFileW(
                wide(&output_path).as_ptr(),
                GENERIC_WRITE,
                FILE_SHARE_WRITE,
                null(),
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED,
                null_mut(),
            )
        })?;

        Ok(Self {
            control,
            input,
            output,
            input_packet_size,
        })
    }

    fn write(&self, data: &[u8]) -> io::Result<()> {
        for chunk in data.chunks(MAX_BULK_TRANSFER) {
            let actual =
                perform(self.output.as_raw_handle(), TIMEOUT_MS, |overlapped, actual| unsafe {
                    WriteFile(
                        self.output.as_raw_handle(),
                        chunk.as_ptr(),
                        chunk.len() as u32,
                        actual,
                        overlapped,
                    )
                })? as usize;
            debug_dump("bulk-out", chunk);
            if actual != chunk.len() {
                return Err(io::Error::new(
                    io::ErrorKind::WriteZero,
                    format!("Rockusb short write: {actual}/{} bytes", chunk.len()),
                ));
            }
        }
        Ok(())
    }

    fn read_packet(&self, length: usize) -> io::Result<Vec<u8>> {
        self.read_packet_with_timeout(length, TIMEOUT_MS)
    }

    fn read_packet_with_timeout(&self, length: usize, timeout_ms: u32) -> io::Result<Vec<u8>> {
        if length == 0 {
            return Err(invalid("Rockusb read length cannot be zero"));
        }
        // The driver requires whole-packet capacity, but a short packet
        // (including a 13-byte CSW) ends the read rather than padding it.
        let capacity = length
            .checked_next_multiple_of(self.input_packet_size)
            .filter(|&length| u32::try_from(length).is_ok())
            .ok_or_else(|| invalid("Rockusb read length out of range"))?;
        let mut data = vec![0u8; capacity];
        let mut total = 0;
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(u64::from(timeout_ms));
        for chunk in data.chunks_mut(MAX_BULK_TRANSFER) {
            let actual = loop {
                let remaining = deadline.saturating_duration_since(std::time::Instant::now());
                if remaining.is_zero() {
                    return Err(timed_out());
                }
                let attempt_ms = u32::try_from(remaining.as_millis())
                    .unwrap_or(u32::MAX)
                    .max(1);
                match perform(
                    self.input.as_raw_handle(),
                    attempt_ms,
                    |overlapped, actual| unsafe {
                        ReadFile(
                            self.input.as_raw_handle(),
                            chunk.as_mut_ptr(),
                            chunk.len() as u32,
                            actual,
                            overlapped,
                        )
                    },
                ) {
                    Ok(actual) => break actual as usize,
                    // rockusb.sys cancels any pending bulk-in with a hardcoded
                    // 5-second timer (STATUS_CANCELLED -> ERROR_OPERATION_ABORTED).
                    // Long-running device commands (DIAG/DDR memtest) only answer
                    // later, so re-arm the read until the overall deadline.
                    Err(error) if error.raw_os_error() == Some(ERROR_OPERATION_ABORTED) => continue,
                    Err(error) => return Err(error),
                }
            };
            if actual > chunk.len() {
                return Err(invalid("Rockusb read exceeded requested capacity"));
            }
            total += actual;
            if actual < chunk.len() {
                break;
            }
        }
        data.truncate(total);
        debug_dump("bulk-in", &data);
        Ok(data)
    }

    fn control_download(&self, index: u16, data: &[u8]) -> io::Result<()> {
        let code = match index {
            0x471 => DOWNLOAD_471,
            0x472 => DOWNLOAD_472,
            _ => return Err(invalid("Unsupported Rockusb maskrom download area")),
        };
        if data.len() > 4096 {
            return Err(invalid("Rockusb maskrom download block exceeds 4096 bytes"));
        }
        let actual =
            perform(self.control.as_raw_handle(), TIMEOUT_MS, |overlapped, actual| unsafe {
                DeviceIoControl(
                    self.control.as_raw_handle(),
                    code,
                    data.as_ptr(),
                    data.len() as u32,
                    null_mut(),
                    0,
                    actual,
                    overlapped,
                )
            })? as usize;
        if actual != data.len() {
            return Err(io::Error::new(
                io::ErrorKind::WriteZero,
                format!("Rockusb download short write: {actual}/{} bytes", data.len()),
            ));
        }
        Ok(())
    }
}

impl From<io::Error> for Error<io::Error> {
    fn from(e: io::Error) -> Self {
        Error::UsbError(e)
    }
}

impl crate::device::Transport for Transport {
    type TransportError = io::Error;

    fn handle_operation<O, T>(&mut self, operation: O) -> Result<T, Error<io::Error>>
    where
        O: OperationSteps<T>,
    {
        let mut operation = operation;
        loop {
            match operation.step() {
                UsbStep::WriteBulk { data } => self.write(data)?,
                UsbStep::ReadBulk { data } => {
                    let buffer = self.read_packet(data.len())?;
                    let copy_len = data.len().min(buffer.len());
                    data[..copy_len].copy_from_slice(&buffer[..copy_len]);
                }
                UsbStep::ReadBulkLong { data } => {
                    let buffer = self.read_packet_with_timeout(data.len(), DIAG_TIMEOUT_MS)?;
                    let copy_len = data.len().min(buffer.len());
                    data[..copy_len].copy_from_slice(&buffer[..copy_len]);
                }
                UsbStep::WriteControl {
                    request_type,
                    request,
                    value,
                    index,
                    data,
                } => {
                    if request_type != 0x40 || request != 0xc || value != 0 {
                        return Err(Error::UsbError(io::Error::new(
                            io::ErrorKind::InvalidInput,
                            "unsupported Rockusb control request",
                        )));
                    }
                    self.control_download(index, data)?;
                }
                UsbStep::Finished(result) => return result.map_err(Error::OperationError),
            }
        }
    }
}

/// The Rockusb device type using the Windows driver transport
pub type RockusbDevice = Device<Transport>;

impl RockusbDevice {
    /// Create a new transport from a device interface path
    pub fn from_interface_path(path: &Path) -> io::Result<Self> {
        let transport = Transport::new(path)?;
        Ok(Device::new(transport))
    }
}

/// Validate a Rockusb configuration descriptor and return the bulk-in packet size
fn packet_size(configuration: &[u8]) -> io::Result<usize> {
    let invalid =
        || io::Error::new(io::ErrorKind::InvalidData, "unsupported Rockusb USB configuration");
    if configuration.len() < 9
        || configuration[0] != 9
        || configuration[1] != 2
        || configuration[4] != 1
        || usize::from(u16::from_le_bytes([configuration[2], configuration[3]]))
            != configuration.len()
    {
        return Err(invalid());
    }
    let mut offset = 9;
    let mut interface = false;
    let mut endpoints = Vec::new();
    while offset < configuration.len() {
        let remaining = &configuration[offset..];
        let length = usize::from(remaining[0]);
        if length < 2 || length > remaining.len() {
            return Err(invalid());
        }
        let descriptor = &remaining[..length];
        match descriptor[1] {
            4 if descriptor.len() >= 9 => {
                if interface || descriptor[2..8] != [0, 0, 2, 0xff, 6, 5] {
                    return Err(invalid());
                }
                interface = true;
            }
            5 if interface && descriptor.len() >= 7 => {
                if descriptor[3] & 3 != 2 {
                    return Err(invalid());
                }
                endpoints.push((
                    descriptor[2],
                    usize::from(u16::from_le_bytes([descriptor[4], descriptor[5]])) & 0x7ff,
                ));
            }
            _ => {}
        }
        offset += length;
    }
    if endpoints.len() != 2
        || endpoints[0].0 & 0x80 == 0
        || endpoints[1].0 & 0x80 != 0
        || !endpoints[0].1.is_power_of_two()
        || endpoints[0].1 > 1024
    {
        return Err(invalid());
    }
    Ok(endpoints[0].1)
}
