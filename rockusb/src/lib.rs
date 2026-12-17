#![cfg_attr(docsrs, feature(doc_auto_cfg))]
#![doc = include_str!("../README.md")]

/// Device wrapper over usb transports
pub mod device;
/// DIAG (TEST_EXTEND) request/response messages
pub mod diag;
/// libusb transport implementation
#[cfg(feature = "libusb")]
pub mod libusb;
/// nusb transport implementation
#[cfg(feature = "nusb")]
pub mod nusb;
/// Windows Rockusb driver transport implementation
#[cfg(all(feature = "windows-driver", target_os = "windows"))]
pub mod windows;
/// sans-io protocol implementations
///
/// This module contains all protocol logic; Each operation implements the [operation::OperationSteps]
/// trait which gives a transport a series of [operation::UsbStep] to execute to complete an
/// operation.
pub mod operation;
/// low-level usb protocol data structures
pub mod protocol;
