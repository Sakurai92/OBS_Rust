//! "OBS Virtual Camera" DirectShow source filter, a port of OBS'
//! plugins/win-dshow/virtualcam-module. Registered with
//! `regsvr32 obsr_vcam.dll` under OBS' CLSID, it reads the
//! `OBSVirtualCamVideo` shared-memory queue written by the virtual camera
//! output and delivers frames (NV12 / I420 / YUY2) to any DirectShow client.

pub mod convert;

#[cfg(windows)]
mod filter;
#[cfg(windows)]
pub use filter::*;
