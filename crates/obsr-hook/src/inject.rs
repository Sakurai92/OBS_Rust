//! DLL injection (inject-helper.c), shared by the app and the 32-bit helper.

use windows::Win32::Foundation::*;
use windows::Win32::System::Diagnostics::Debug::WriteProcessMemory;
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::System::Memory::*;
use windows::Win32::System::Threading::*;

/// Load `dll` into process `pid` (inject-helper.c inject_library_obf, without
/// the obfuscation). The caller must have the target's bitness
/// (64-bit app, or the 32-bit `obsr_inject` helper for WOW64 targets).
pub fn inject_library(pid: u32, dll: &std::path::Path) -> Result<(), String> {
    unsafe {
        let proc = OpenProcess(
            PROCESS_CREATE_THREAD
                | PROCESS_QUERY_INFORMATION
                | PROCESS_VM_OPERATION
                | PROCESS_VM_WRITE
                | PROCESS_VM_READ,
            false,
            pid,
        )
        .map_err(|e| format!("OpenProcess: {e}"))?;
        let path: Vec<u16> = dll
            .as_os_str()
            .to_string_lossy()
            .encode_utf16()
            .chain([0])
            .collect();
        let bytes = path.len() * 2;
        let mem = VirtualAllocEx(proc, None, bytes, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        if mem.is_null() {
            let _ = CloseHandle(proc);
            return Err("VirtualAllocEx failed".into());
        }
        let r = (|| {
            WriteProcessMemory(proc, mem, path.as_ptr() as _, bytes, None)
                .map_err(|e| format!("WriteProcessMemory: {e}"))?;
            let k32 =
                GetModuleHandleW(windows::core::w!("kernel32.dll")).map_err(|e| e.to_string())?;
            let ll = GetProcAddress(k32, windows::core::s!("LoadLibraryW"))
                .ok_or("LoadLibraryW not found")?;
            let th = CreateRemoteThread(
                proc,
                None,
                0,
                Some(std::mem::transmute::<
                    unsafe extern "system" fn() -> isize,
                    unsafe extern "system" fn(*mut core::ffi::c_void) -> u32,
                >(ll)),
                Some(mem),
                0,
                None,
            )
            .map_err(|e| format!("CreateRemoteThread: {e}"))?;
            WaitForSingleObject(th, 5000);
            let mut code = 0u32;
            let _ = GetExitCodeThread(th, &mut code);
            let _ = CloseHandle(th);
            if code == 0 {
                return Err("LoadLibraryW failed in the target".into());
            }
            Ok(())
        })();
        let _ = VirtualFreeEx(proc, mem, 0, MEM_RELEASE);
        let _ = CloseHandle(proc);
        r
    }
}
