//! Vulkan game capture (graphics-hook vulkan-capture.c): an implicit
//! Vulkan layer. The loader puts it into every Vulkan application (manifest
//! `obsr-vulkan64.json` registered under HKCU\Software\Khronos\Vulkan\
//! ImplicitLayers, disabled with DISABLE_VULKAN_OBSR_CAPTURE=1). While OBS_Rust
//! captures the process (keepalive in the hook info mapping), every present
//! copies the swap chain image into a host-visible buffer and publishes it
//! through the same shared-memory path the OpenGL / D3D9 hooks use.
//!
//! OBS shares the image with D3D11 through external memory; the copy here
//! goes through system memory instead (simpler, slower, same result).

#[cfg(windows)]
mod layer;
#[cfg(windows)]
pub use layer::*;

/// Layer name in the manifest.
pub const LAYER_NAME: &str = "VK_LAYER_OBSR_capture";

/// The JSON manifest for the layer DLL at `dll` (path escaped for JSON).
pub fn manifest(dll: &str) -> String {
    let p = dll.replace('\\', "\\\\");
    format!(
        r#"{{
    "file_format_version": "1.1.2",
    "layer": {{
        "name": "{LAYER_NAME}",
        "type": "GLOBAL",
        "library_path": "{p}",
        "api_version": "1.3.0",
        "implementation_version": "1",
        "description": "OBS_Rust game capture",
        "functions": {{
            "vkGetInstanceProcAddr": "OBSR_GetInstanceProcAddr",
            "vkGetDeviceProcAddr": "OBSR_GetDeviceProcAddr",
            "vkNegotiateLoaderLayerInterfaceVersion": "OBSR_NegotiateLoaderLayerInterfaceVersion"
        }},
        "disable_environment": {{
            "DISABLE_VULKAN_OBSR_CAPTURE": "1"
        }}
    }}
}}
"#
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn manifest_is_json() {
        let m = super::manifest(r"C:\x\obsr_vklayer.dll");
        assert!(m.contains(r#""library_path": "C:\\x\\obsr_vklayer.dll""#));
        assert!(m.contains("OBSR_GetInstanceProcAddr"));
    }
}
