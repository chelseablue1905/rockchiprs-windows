//! DIAG (TEST_EXTEND) request/response messages.
//!
//! Byte layout must match the device side (`u-boot include/peripherals_test.h`):
//! both messages are 64 bytes, little-endian, with a trailing byte-sum checksum
//! that excludes the checksum field itself.

pub const TEST_MSG_SIZE: usize = 64;pub const DIAG_REQ_MAGIC: u32 = 0xAA55_AA55;
pub const DIAG_RES_MAGIC: u32 = 0x55AA_55AA;
/// DIAG protocol version used by the device implementation.
pub const DIAG_VERSION: u32 = 1;

#[repr(u32)]
#[derive(Debug, Eq, PartialEq, Clone, Copy)]
pub enum DiagCmdId {
    Ddr = 0,
    Flash = 1,
}

#[repr(u32)]
#[derive(Debug, Eq, PartialEq, Clone, Copy)]
pub enum DiagStatus {
    Pass = 0,
    FailUnknown = 1,
    FailInvalidParam = 2,
    FailDdrError = 3,
    FailFlashError = 4,
}

impl DiagStatus {
    pub fn from_u32(value: u32) -> DiagStatus {
        match value {
            0 => DiagStatus::Pass,
            1 => DiagStatus::FailUnknown,
            2 => DiagStatus::FailInvalidParam,
            3 => DiagStatus::FailDdrError,
            4 => DiagStatus::FailFlashError,
            _ => DiagStatus::FailUnknown,
        }
    }

    /// Name matching the C++ tool's `ddr_test_status_str` output.
    pub fn as_str(&self) -> &'static str {
        match self {
            DiagStatus::Pass => "PASS",
            DiagStatus::FailUnknown => "FAIL_UNKNOWN",
            DiagStatus::FailInvalidParam => "FAIL_INVALID_PARAM",
            DiagStatus::FailDdrError => "FAIL_DDR_ERROR",
            DiagStatus::FailFlashError => "FAIL_FLASH_ERROR",
        }
    }
}

/// Byte-wise accumulation checksum over the message without the checksum word.
fn checksum(message: &[u8]) -> u32 {
    message[..TEST_MSG_SIZE - 4].iter().map(|b| u32::from(*b)).sum()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagRequest {
    bytes: [u8; TEST_MSG_SIZE],
}

impl Default for DiagRequest {
    fn default() -> Self {
        Self::new()
    }
}

impl DiagRequest {
    /// Build a request header; call [`DiagRequest::set_ddr_params`] or
    /// [`DiagRequest::set_flash_params`] and the checksum is finalized on use.
    pub fn new() -> Self {
        let mut bytes = [0u8; TEST_MSG_SIZE];
        bytes[0..4].copy_from_slice(&DIAG_REQ_MAGIC.to_le_bytes());
        Self { bytes }
    }

    fn finalize(mut self, cmd_id: DiagCmdId) -> Self {
        self.bytes[4..8].copy_from_slice(&(cmd_id as u32).to_le_bytes());
        // timeout at 8..12 stays zero (device waits indefinitely)
        self.bytes[12..16].copy_from_slice(&DIAG_VERSION.to_le_bytes());
        self
    }

    /// Configure a DDR memtest request. `base_addr`/`test_size` of zero let the
    /// device test its own memory layout.
    pub fn ddr(base_addr: u64, test_size: u64, mask: u32, loop_count: u32) -> Self {
        let mut request = Self::new().finalize(DiagCmdId::Ddr);
        request.bytes[16..24].copy_from_slice(&base_addr.to_le_bytes());
        request.bytes[24..32].copy_from_slice(&test_size.to_le_bytes());
        request.bytes[32..36].copy_from_slice(&mask.to_le_bytes());
        request.bytes[36..40].copy_from_slice(&loop_count.to_le_bytes());
        let sum = checksum(&request.bytes);
        request.bytes[60..64].copy_from_slice(&sum.to_le_bytes());
        request
    }

    /// Configure a flash (eMMC/NAND) bench request.
    pub fn flash(
        bench_lba_addr: u64,
        bench_size_kb: u32,
        flash_type: u32,
        partition: u32,
        mask: u32,
    ) -> Self {
        let mut request = Self::new().finalize(DiagCmdId::Flash);
        request.bytes[16..24].copy_from_slice(&bench_lba_addr.to_le_bytes());
        request.bytes[24..28].copy_from_slice(&bench_size_kb.to_le_bytes());
        request.bytes[28..32].copy_from_slice(&flash_type.to_le_bytes());
        request.bytes[32..36].copy_from_slice(&partition.to_le_bytes());
        request.bytes[36..40].copy_from_slice(&mask.to_le_bytes());
        let sum = checksum(&request.bytes);
        request.bytes[60..64].copy_from_slice(&sum.to_le_bytes());
        request
    }

    pub fn inner(&self) -> &[u8; TEST_MSG_SIZE] {
        &self.bytes
    }

    /// Rebuild a request from its raw on-wire bytes.
    pub fn from_bytes(bytes: [u8; TEST_MSG_SIZE]) -> Self {
        Self { bytes }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiagResponse {
    bytes: [u8; TEST_MSG_SIZE],
}

impl DiagResponse {
    pub fn from_bytes(bytes: [u8; TEST_MSG_SIZE]) -> Result<Self, DiagError> {
        let magic = u32::from_le_bytes(bytes[0..4].try_into().unwrap());
        if magic != DIAG_RES_MAGIC {
            return Err(DiagError::InvalidMagic(magic));
        }
        let expected = u32::from_le_bytes(bytes[60..64].try_into().unwrap());
        if checksum(&bytes) != expected {
            return Err(DiagError::InvalidChecksum);
        }
        Ok(Self { bytes })
    }

    pub fn cmd_id(&self) -> u32 {
        u32::from_le_bytes(self.bytes[4..8].try_into().unwrap())
    }

    pub fn status(&self) -> DiagStatus {
        DiagStatus::from_u32(u32::from_le_bytes(self.bytes[8..12].try_into().unwrap()))
    }

    pub fn version(&self) -> u32 {
        u32::from_le_bytes(self.bytes[12..16].try_into().unwrap())
    }

    /// DDR result fields: failed address, expected and actual data.
    pub fn ddr(&self) -> (u64, u64, u64, u32) {
        (
            u64::from_le_bytes(self.bytes[16..24].try_into().unwrap()),
            u64::from_le_bytes(self.bytes[24..32].try_into().unwrap()),
            u64::from_le_bytes(self.bytes[32..40].try_into().unwrap()),
            u32::from_le_bytes(self.bytes[40..44].try_into().unwrap()),
        )
    }

    /// Flash result fields: (pre_eol_info, life_type_a, life_type_b,
    /// rpmb_provisioned, md_year, rw_speed_mbps, new_bad_blocks, failed_mask).
    pub fn flash(&self) -> (u8, u8, u8, u8, u32, u32, u32, u32) {
        (
            self.bytes[16],
            self.bytes[17],
            self.bytes[18],
            self.bytes[19],
            u32::from_le_bytes(self.bytes[20..24].try_into().unwrap()),
            u32::from_le_bytes(self.bytes[24..28].try_into().unwrap()),
            u32::from_le_bytes(self.bytes[28..32].try_into().unwrap()),
            u32::from_le_bytes(self.bytes[32..36].try_into().unwrap()),
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum DiagError {
    #[error("Invalid DIAG response magic: {0:#010x}")]
    InvalidMagic(u32),
    #[error("DIAG response checksum mismatch")]
    InvalidChecksum,
}

#[cfg(test)]
mod test {
    use super::*;

    #[test]
    fn ddr_request_layout_matches_cpp_struct() {
        let request = DiagRequest::ddr(0, 0, 0x7, 1);
        let bytes = request.inner();
        assert_eq!(&bytes[0..4], &DIAG_REQ_MAGIC.to_le_bytes());
        assert_eq!(&bytes[4..8], &0u32.to_le_bytes());
        assert_eq!(&bytes[8..12], &0u32.to_le_bytes());
        assert_eq!(&bytes[12..16], &DIAG_VERSION.to_le_bytes());
        assert_eq!(&bytes[32..36], &0x7u32.to_le_bytes());
        assert_eq!(&bytes[36..40], &1u32.to_le_bytes());
        let sum: u32 = bytes[..60].iter().map(|b| u32::from(*b)).sum();
        assert_eq!(&bytes[60..64], &sum.to_le_bytes());
        assert_eq!(bytes.len(), 64);
    }

    #[test]
    fn response_parses_ddr_fields_and_rejects_bad_checksum() {
        let mut bytes = [0u8; TEST_MSG_SIZE];
        bytes[0..4].copy_from_slice(&DIAG_RES_MAGIC.to_le_bytes());
        bytes[4..8].copy_from_slice(&0u32.to_le_bytes());
        bytes[8..12].copy_from_slice(&3u32.to_le_bytes());
        bytes[16..24].copy_from_slice(&0x1000u64.to_le_bytes());
        bytes[24..32].copy_from_slice(&0x55u64.to_le_bytes());
        bytes[32..40].copy_from_slice(&0xaau64.to_le_bytes());
        bytes[40..44].copy_from_slice(&0x7u32.to_le_bytes());
        let sum: u32 = bytes[..60].iter().map(|b| u32::from(*b)).sum();
        bytes[60..64].copy_from_slice(&sum.to_le_bytes());
        let response = DiagResponse::from_bytes(bytes).unwrap();
        assert_eq!(response.status(), DiagStatus::FailDdrError);
        assert_eq!(response.ddr(), (0x1000, 0x55, 0xaa, 0x7));

        bytes[63] ^= 0xff;
        assert!(DiagResponse::from_bytes(bytes).is_err());
    }
}
