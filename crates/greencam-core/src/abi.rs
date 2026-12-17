//! Two-tier control-plane ABI headers (AM-27, AM-32, AGENTS.md).

use std::borrow::Cow;

use crate::inference::PipelineError;

pub use crate::budget::MAX_UNIFORM_BYTES;

/// Host ABI version expected in [`UpdateResult::abi_version`].
pub const HOST_API_VERSION: u32 = 1;

/// ASCII `"GCUR"` (`GreenCam UpdateResult`) encoded in little-endian.
pub const UPDATE_RESULT_MAGIC: u32 = 0x5255_4347;

/// Per-frame timing and surface dimensions passed into Tier 2 plugin `update()`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[repr(C)]
pub struct FrameContext {
    pub dt_sec: f32,
    pub time_sec: f32,
    pub pts_ns: u64,
    pub width: u32,
    pub height: u32,
}

/// Fixed-layout status header returned by Tier 2 plugin `update()`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[repr(C)]
pub struct UpdateResult {
    pub magic: u32,
    pub abi_version: u16,
    /// `0` skips the plugin's GPU pass completely (0 GPU bandwidth, AM-32); non-zero executes it.
    pub active: u16,
    /// Validated against [`MAX_UNIFORM_BYTES`] (65,536 B, AM-27).
    pub uniform_len: u32,
}

const _: () = assert!(core::mem::size_of::<FrameContext>() == 24);
const _: () = assert!(core::mem::align_of::<FrameContext>() == 8);
const _: () = assert!(core::mem::size_of::<UpdateResult>() == 12);
const _: () = assert!(core::mem::align_of::<UpdateResult>() == 4);

impl UpdateResult {
    /// Validates the ABI header and uniform payload length.
    ///
    /// Returns `Ok(false)` when `active == 0` (pass skipped), `Ok(true)` when
    /// `active != 0` and `uniform_len <= MAX_UNIFORM_BYTES`, or
    /// `Err(PipelineError::PluginTrapped(_))` on magic, version, or budget violations.
    pub fn validate(&self) -> Result<bool, PipelineError> {
        if self.magic != UPDATE_RESULT_MAGIC {
            return Err(PipelineError::PluginTrapped(Cow::Borrowed(
                "invalid UpdateResult magic",
            )));
        }
        if u32::from(self.abi_version) != HOST_API_VERSION {
            return Err(PipelineError::PluginTrapped(Cow::Borrowed(
                "UpdateResult abi_version mismatch",
            )));
        }
        if (self.uniform_len as usize) > MAX_UNIFORM_BYTES {
            return Err(PipelineError::PluginTrapped(Cow::Borrowed(
                "uniform_len exceeds MAX_UNIFORM_BYTES",
            )));
        }
        Ok(self.active != 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn valid_result(active: u16, uniform_len: u32) -> UpdateResult {
        UpdateResult {
            magic: UPDATE_RESULT_MAGIC,
            abi_version: HOST_API_VERSION as u16,
            active,
            uniform_len,
        }
    }

    #[test]
    fn magic_bytes_match_little_endian_gcur() {
        assert_eq!(UPDATE_RESULT_MAGIC.to_le_bytes(), *b"GCUR");
    }

    #[test]
    fn validate_accepts_inactive_pass_and_returns_false() {
        let res = valid_result(0, 0);
        assert_eq!(res.validate(), Ok(false));
    }

    #[test]
    fn validate_accepts_active_pass_at_max_uniform_bytes() {
        assert_eq!(MAX_UNIFORM_BYTES, 65_536);
        let res = valid_result(1, MAX_UNIFORM_BYTES as u32);
        assert_eq!(res.validate(), Ok(true));

        let nonzero_res = valid_result(u16::MAX, 0);
        assert_eq!(nonzero_res.validate(), Ok(true));
    }

    #[test]
    fn validate_rejects_bad_magic() {
        let mut res = valid_result(1, 0);
        res.magic = 0xDEAD_BEEF;
        assert!(matches!(
            res.validate(),
            Err(PipelineError::PluginTrapped(_))
        ));

        res.active = 0;
        assert!(matches!(
            res.validate(),
            Err(PipelineError::PluginTrapped(_))
        ));
    }

    #[test]
    fn validate_rejects_wrong_abi_version() {
        let mut res = valid_result(1, 0);
        res.abi_version = 2;
        assert!(matches!(
            res.validate(),
            Err(PipelineError::PluginTrapped(_))
        ));

        res.abi_version = 0;
        res.active = 0;
        assert!(matches!(
            res.validate(),
            Err(PipelineError::PluginTrapped(_))
        ));
    }

    #[test]
    fn validate_rejects_uniform_len_above_max() {
        let res = valid_result(1, 65_537);
        assert!(matches!(
            res.validate(),
            Err(PipelineError::PluginTrapped(_))
        ));

        let inactive_over = valid_result(0, 65_537);
        assert!(matches!(
            inactive_over.validate(),
            Err(PipelineError::PluginTrapped(_))
        ));
    }
}
