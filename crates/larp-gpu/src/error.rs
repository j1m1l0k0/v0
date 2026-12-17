//! Structured error taxonomy for the Direct3D 12 graphics runtime, shader
//! translation/compilation pipeline, memory budget manager, and external
//! optional SDK integrations.
#![forbid(unsafe_code)]

use std::fmt;

use crate::object::HRESULT;

/// Result alias using the structured [`GpuError`] taxonomy.
pub type GpuResult<T> = Result<T, GpuError>;

/// Structured, recoverable graphics infrastructure errors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GpuError {
    DeviceInitialization {
        reason: String,
        hresult: HRESULT,
    },
    UnsupportedCapability {
        feature: &'static str,
        detail: String,
    },
    InvalidResourceDescription {
        reason: String,
    },
    InvalidDescriptor {
        reason: String,
    },
    ShaderParsing {
        reason: String,
    },
    ShaderTranslation {
        reason: String,
    },
    ShaderCompilation {
        reason: String,
    },
    PipelineCreation {
        reason: String,
        hresult: HRESULT,
    },
    GpuSynchronization {
        queue: &'static str,
        reason: String,
    },
    MemoryBudgetExhaustion {
        requested_bytes: u64,
        available_bytes: u64,
        budget_bytes: u64,
    },
    ExternalBinaryIncompatibility {
        component: &'static str,
        path: String,
        reason: String,
    },
    DeviceLoss {
        reason: String,
        removed_reason: HRESULT,
    },
    AbiIncompatibility {
        boundary: &'static str,
        reason: String,
    },
}

impl fmt::Display for GpuError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DeviceInitialization { reason, hresult } => write!(
                f,
                "device initialization failure: {reason} (hresult={:#010x})",
                *hresult as u32
            ),
            Self::UnsupportedCapability { feature, detail } => {
                write!(f, "unsupported GPU capability: {feature} ({detail})")
            }
            Self::InvalidResourceDescription { reason } => {
                write!(f, "invalid resource description: {reason}")
            }
            Self::InvalidDescriptor { reason } => write!(f, "invalid descriptor: {reason}"),
            Self::ShaderParsing { reason } => write!(f, "shader parsing failure: {reason}"),
            Self::ShaderTranslation { reason } => {
                write!(f, "shader translation failure: {reason}")
            }
            Self::ShaderCompilation { reason } => {
                write!(f, "shader compilation failure: {reason}")
            }
            Self::PipelineCreation { reason, hresult } => write!(
                f,
                "pipeline creation failure: {reason} (hresult={:#010x})",
                *hresult as u32
            ),
            Self::GpuSynchronization { queue, reason } => {
                write!(f, "GPU synchronization failure on {queue}: {reason}")
            }
            Self::MemoryBudgetExhaustion {
                requested_bytes,
                available_bytes,
                budget_bytes,
            } => write!(
                f,
                "GPU memory budget exhausted: requested {requested_bytes} bytes, available {available_bytes} of {budget_bytes} byte budget"
            ),
            Self::ExternalBinaryIncompatibility {
                component,
                path,
                reason,
            } => write!(
                f,
                "external binary incompatibility for {component} ({path}): {reason}"
            ),
            Self::DeviceLoss {
                reason,
                removed_reason,
            } => write!(
                f,
                "GPU device lost: {reason} (removed_reason={:#010x})",
                *removed_reason as u32
            ),
            Self::AbiIncompatibility { boundary, reason } => {
                write!(f, "ABI incompatibility in {boundary}: {reason}")
            }
        }
    }
}

impl std::error::Error for GpuError {}

impl GpuError {
    /// Classifies a `larp_shader::ShaderError` into parsing vs. translation failure.
    pub fn from_shader_error(err: &larp_shader::ShaderError) -> Self {
        match err {
            larp_shader::ShaderError::NotDxbc | larp_shader::ShaderError::Malformed(_) => {
                Self::ShaderParsing {
                    reason: err.to_string(),
                }
            }
            larp_shader::ShaderError::Isa { .. } | larp_shader::ShaderError::Unsupported { .. } => {
                Self::ShaderTranslation {
                    reason: err.to_string(),
                }
            }
        }
    }

    /// Classifies a Win32/D3D12 `windows::core::Error` with context, distinguishing device loss.
    pub fn from_d3d12(context: impl Into<String>, err: &windows::core::Error) -> Self {
        let code = err.code().0;
        if matches!(
            code as u32,
            0x887A_0005 | 0x887A_0006 | 0x887A_0007 | 0x887A_0020
        ) {
            Self::DeviceLoss {
                reason: format!("{}: {err}", context.into()),
                removed_reason: code,
            }
        } else {
            Self::DeviceInitialization {
                reason: format!("{}: {err}", context.into()),
                hresult: code,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shader_errors_classify_into_parsing_and_translation() {
        let parse_err = GpuError::from_shader_error(&larp_shader::ShaderError::NotDxbc);
        assert!(matches!(parse_err, GpuError::ShaderParsing { .. }));
        assert!(parse_err.to_string().contains("shader parsing failure"));

        let trans_err = GpuError::from_shader_error(&larp_shader::ShaderError::Unsupported {
            offset: 0x40,
            what: "test opcode",
        });
        assert!(matches!(trans_err, GpuError::ShaderTranslation { .. }));
        assert!(trans_err.to_string().contains("shader translation failure"));
    }

    #[test]
    fn d3d12_device_removed_codes_classify_as_device_loss() {
        let removed =
            windows::core::Error::from_hresult(windows::core::HRESULT(0x887A_0005u32 as i32));
        let err = GpuError::from_d3d12("ExecuteCommandLists", &removed);
        assert!(matches!(
            err,
            GpuError::DeviceLoss {
                removed_reason,
                ..
            } if removed_reason as u32 == 0x887A_0005
        ));
    }
}
