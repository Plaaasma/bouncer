//! The slice of the native API this program needs. Layouts are the documented-by-convention
//! x64/ARM64 ones, stable since Windows 10.
#![allow(non_snake_case, non_upper_case_globals)]
use std::ffi::c_void;
use windows_sys::Win32::Foundation::{HANDLE, NTSTATUS};

pub const STATUS_INFO_LENGTH_MISMATCH: NTSTATUS = 0xC0000004u32 as i32;
pub const STATUS_BUFFER_TOO_SMALL: NTSTATUS = 0xC0000023u32 as i32;
pub const STATUS_BUFFER_OVERFLOW: NTSTATUS = 0x80000005u32 as i32;

pub const SystemProcessInformation: u32 = 5;
pub const SystemProcessorPerformanceInformation: u32 = 8;
pub const SystemExtendedHandleInformation: u32 = 64;
pub const SystemMemoryListInformation: u32 = 80;
pub const SystemProcessIdInformation: u32 = 88;
/// Like SystemProcessInformation plus disk counters and the user SID. Needs admin.
pub const SystemFullProcessInformation: u32 = 148;

pub const ProcessBasicInformation: u32 = 0;
pub const ProcessWow64Information: u32 = 26;
pub const ProcessBreakOnTermination: u32 = 29;
pub const ProcessHandleInformation: u32 = 51;
pub const ProcessCommandLineInformation: u32 = 60;

pub const ObjectNameInformation: u32 = 1;
pub const ObjectTypeInformation: u32 = 2;

pub const FileProcessIdsUsingFileInformation: u32 = 47;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct UNICODE_STRING {
    pub Length: u16,
    pub MaximumLength: u16,
    pub Buffer: *const u16,
}
impl UNICODE_STRING {
    /// # Safety
    /// `Buffer` must be null or valid for `Length` bytes.
    pub unsafe fn to_string(&self) -> String {
        if self.Buffer.is_null() || self.Length == 0 {
            return String::new();
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(self.Buffer, self.Length as usize / 2))
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SYSTEM_PROCESS_INFORMATION {
    pub NextEntryOffset: u32,
    pub NumberOfThreads: u32,
    pub WorkingSetPrivateSize: i64,
    pub HardFaultCount: u32,
    pub NumberOfThreadsHighWatermark: u32,
    pub CycleTime: u64,
    pub CreateTime: i64,
    pub UserTime: i64,
    pub KernelTime: i64,
    pub ImageName: UNICODE_STRING,
    pub BasePriority: i32,
    pub UniqueProcessId: usize,
    pub InheritedFromUniqueProcessId: usize,
    pub HandleCount: u32,
    pub SessionId: u32,
    pub UniqueProcessKey: usize,
    pub PeakVirtualSize: usize,
    pub VirtualSize: usize,
    pub PageFaultCount: u32,
    pub PeakWorkingSetSize: usize,
    pub WorkingSetSize: usize,
    pub QuotaPeakPagedPoolUsage: usize,
    pub QuotaPagedPoolUsage: usize,
    pub QuotaPeakNonPagedPoolUsage: usize,
    pub QuotaNonPagedPoolUsage: usize,
    pub PagefileUsage: usize,
    pub PeakPagefileUsage: usize,
    pub PrivatePageCount: usize,
    pub ReadOperationCount: u64,
    pub WriteOperationCount: u64,
    pub OtherOperationCount: u64,
    pub ReadTransferCount: u64,
    pub WriteTransferCount: u64,
    pub OtherTransferCount: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SYSTEM_THREAD_INFORMATION {
    pub KernelTime: i64,
    pub UserTime: i64,
    pub CreateTime: i64,
    pub WaitTime: u32,
    pub StartAddress: usize,
    pub UniqueProcess: usize,
    pub UniqueThread: usize,
    pub Priority: i32,
    pub BasePriority: i32,
    pub ContextSwitches: u32,
    pub ThreadState: u32,
    pub WaitReason: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SYSTEM_EXTENDED_THREAD_INFORMATION {
    pub ThreadInfo: SYSTEM_THREAD_INFORMATION,
    pub StackBase: usize,
    pub StackLimit: usize,
    pub Win32StartAddress: usize,
    pub TebBase: usize,
    pub Reserved: [usize; 3],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SYSTEM_PROCESS_INFORMATION_EXTENSION {
    pub BytesRead: u64,
    pub BytesWritten: u64,
    pub ReadOperationCount: u64,
    pub WriteOperationCount: u64,
    pub FlushOperationCount: u64,
    pub ContextSwitches: u64,
    pub Flags: u32,
    pub UserSidOffset: u32,
    pub PackageFullNameOffset: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION {
    pub IdleTime: i64,
    pub KernelTime: i64,
    pub UserTime: i64,
    pub DpcTime: i64,
    pub InterruptTime: i64,
    pub InterruptCount: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct SYSTEM_MEMORY_LIST_INFORMATION {
    pub ZeroPageCount: usize,
    pub FreePageCount: usize,
    pub ModifiedPageCount: usize,
    pub ModifiedNoWritePageCount: usize,
    pub BadPageCount: usize,
    pub PageCountByPriority: [usize; 8],
    pub RepurposedPagesByPriority: [usize; 8],
    pub ModifiedPageCountPageFile: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SYSTEM_HANDLE_TABLE_ENTRY_INFO_EX {
    pub Object: usize,
    pub UniqueProcessId: usize,
    pub HandleValue: usize,
    pub GrantedAccess: u32,
    pub CreatorBackTraceIndex: u16,
    pub ObjectTypeIndex: u16,
    pub HandleAttributes: u32,
    pub Reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PROCESS_HANDLE_TABLE_ENTRY_INFO {
    pub HandleValue: usize,
    pub HandleCount: usize,
    pub PointerCount: usize,
    pub GrantedAccess: u32,
    pub ObjectTypeIndex: u32,
    pub HandleAttributes: u32,
    pub Reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct PROCESS_BASIC_INFORMATION {
    pub ExitStatus: i32,
    pub PebBaseAddress: usize,
    pub AffinityMask: usize,
    pub BasePriority: i32,
    pub UniqueProcessId: usize,
    pub InheritedFromUniqueProcessId: usize,
}

#[link(name = "ntdll")]
extern "system" {
    pub fn NtQuerySystemInformation(class: u32, buf: *mut c_void, len: u32, ret: *mut u32) -> NTSTATUS;
    pub fn NtQuerySystemInformationEx(class: u32, input: *const c_void, inlen: u32, buf: *mut c_void, len: u32, ret: *mut u32) -> NTSTATUS;
    pub fn NtQueryInformationProcess(h: HANDLE, class: u32, buf: *mut c_void, len: u32, ret: *mut u32) -> NTSTATUS;
    pub fn NtQueryInformationFile(h: HANDLE, iosb: *mut [usize; 2], buf: *mut c_void, len: u32, class: u32) -> NTSTATUS;
    pub fn NtQueryObject(h: HANDLE, class: u32, buf: *mut c_void, len: u32, ret: *mut u32) -> NTSTATUS;
    pub fn NtSuspendProcess(h: HANDLE) -> NTSTATUS;
    pub fn NtResumeProcess(h: HANDLE) -> NTSTATUS;
    pub fn RtlNtStatusToDosError(st: NTSTATUS) -> u32;
    pub fn RtlAdjustPrivilege(privilege: u32, enable: u8, thread: u8, was: *mut u8) -> NTSTATUS;
}

pub const SE_DEBUG_PRIVILEGE: u32 = 20;
pub const SE_PROFILE_SINGLE_PROCESS_PRIVILEGE: u32 = 13;
pub const SE_INC_WORKING_SET_PRIVILEGE: u32 = 33;

/// Switches a privilege on for this process. Fails quietly when the token doesn't hold it.
pub fn enable_privilege(p: u32) -> bool {
    let mut was = 0;
    unsafe { RtlAdjustPrivilege(p, 1, 0, &mut was) >= 0 }
}

/// Bytes the kernel filled in. Records inside are copied out, never referenced in place: the detailed
/// process list packs them without regard to alignment.
#[derive(Clone, Copy)]
pub struct Bytes<'a>(pub &'a [u8]);
impl<'a> Bytes<'a> {
    pub fn new(buf: &'a [u64], used: usize) -> Self {
        // SAFETY: any initialised memory can be viewed as bytes, and the length stays within `buf`.
        Bytes(unsafe { std::slice::from_raw_parts(buf.as_ptr().cast(), used.min(buf.len() * 8)) })
    }

    /// Copies out the record at `off`, or None if it wouldn't fit.
    ///
    /// # Safety
    /// `T` must be plain data, valid for any bit pattern.
    pub unsafe fn at<T: Copy>(&self, off: usize) -> Option<T> {
        let end = off.checked_add(std::mem::size_of::<T>())?;
        (end <= self.0.len()).then(|| self.0.as_ptr().add(off).cast::<T>().read_unaligned())
    }

    /// Copies out the SID at `off` into aligned memory.
    pub fn sid(&self, off: usize) -> Option<[u32; 17]> {
        let words = 2 + *self.0.get(off + 1)? as usize;
        let src = self.0.get(off..off + words * 4)?;
        let mut sid = [0u32; 17];
        for (d, s) in sid.get_mut(..words)?.iter_mut().zip(src.chunks_exact(4)) {
            *d = u32::from_ne_bytes([s[0], s[1], s[2], s[3]]);
        }
        Some(sid)
    }
}

/// Runs a variable-length system query, growing `buf` until it fits. Returns bytes used.
pub fn query_system(class: u32, buf: &mut Vec<u64>) -> Result<usize, NTSTATUS> {
    if buf.is_empty() {
        buf.resize(64 * 1024, 0);
    }
    for _ in 0..8 {
        let mut ret = 0u32;
        let st = unsafe { NtQuerySystemInformation(class, buf.as_mut_ptr().cast(), (buf.len() * 8) as u32, &mut ret) };
        if st == STATUS_INFO_LENGTH_MISMATCH || st == STATUS_BUFFER_TOO_SMALL {
            // Leave headroom: the table can grow between the two calls.
            let want = (ret as usize).max(buf.len() * 8) / 8;
            *buf = vec![0; want + want / 4 + 1024];
            continue;
        }
        return if st >= 0 { Ok(ret as usize) } else { Err(st) };
    }
    Err(STATUS_INFO_LENGTH_MISMATCH)
}

/// Process image name as an NT path, which works even for protected processes.
pub fn image_path_nt(pid: u32) -> Option<String> {
    #[repr(C)]
    struct Q {
        pid: usize,
        name: UNICODE_STRING,
    }
    let mut buf = [0u16; 1024];
    let mut q = Q { pid: pid as usize, name: UNICODE_STRING { Length: 0, MaximumLength: (buf.len() * 2) as u16, Buffer: buf.as_mut_ptr() } };
    let st = unsafe { NtQuerySystemInformation(SystemProcessIdInformation, (&mut q as *mut Q).cast(), std::mem::size_of::<Q>() as u32, std::ptr::null_mut()) };
    if st < 0 || q.name.Length == 0 {
        return None;
    }
    Some(String::from_utf16_lossy(&buf[..q.name.Length as usize / 2]))
}

/// Maps `\Device\HarddiskVolume3\x` to `C:\x`, and registry roots to their short names.
pub struct DeviceMap(Vec<(String, String)>);
impl DeviceMap {
    pub fn load() -> Self {
        use windows_sys::Win32::Storage::FileSystem::*;
        let mut v = vec![];
        let mask = unsafe { GetLogicalDrives() };
        for i in 0..26u8 {
            if mask & (1 << i) == 0 {
                continue;
            }
            let letter = format!("{}:", (b'A' + i) as char);
            let mut buf = [0u16; 512];
            let n = unsafe { QueryDosDeviceW(crate::util::w(&letter).as_ptr(), buf.as_mut_ptr(), buf.len() as u32) };
            if n > 0 {
                v.push((crate::util::from_w(&buf), letter));
            }
        }
        v.push(("\\Device\\Mup".into(), "\\".into()));
        v.push(("\\REGISTRY\\MACHINE".into(), "HKLM".into()));
        v.push(("\\REGISTRY\\USER".into(), "HKU".into()));
        DeviceMap(v)
    }
    pub fn to_dos(&self, nt: &str) -> String {
        for (dev, dos) in &self.0 {
            if let (Some(head), Some(tail)) = (nt.get(..dev.len()), nt.get(dev.len()..)) {
                if head.eq_ignore_ascii_case(dev) && (tail.is_empty() || tail.starts_with('\\')) {
                    return format!("{dos}{tail}");
                }
            }
        }
        nt.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::{offset_of, size_of};

    /// Offsets checked against the Windows SDK / PDB layouts. A drift here would mean garbage data.
    #[test]
    fn records_never_read_past_the_end() {
        let buf = [0x0102_0304_0506_0708u64, 9, 0];
        let b = Bytes::new(&buf, 20);
        unsafe {
            assert_eq!(b.at::<u64>(8), Some(9));
            assert_eq!(b.at::<u32>(3), Some(u32::from_le_bytes([5, 4, 3, 2])));
            assert_eq!(b.at::<u64>(13), None);
            assert_eq!(b.at::<u64>(usize::MAX - 3), None);
        }
        assert!(b.sid(19).is_none() && b.sid(500).is_none());
        // S-1-5-18: one sub-authority, placed off alignment.
        let raw = [0u8, 1, 1, 0, 0, 0, 0, 0, 5, 18, 0, 0, 0];
        let s = Bytes(&raw).sid(1).unwrap();
        assert_eq!((s[0], s[1], s[2]), (0x101, 0x0500_0000, 18));
    }

    #[test]
    fn struct_layouts() {
        assert_eq!(size_of::<SYSTEM_PROCESS_INFORMATION>(), 0x100);
        assert_eq!(offset_of!(SYSTEM_PROCESS_INFORMATION, UniqueProcessId), 0x50);
        assert_eq!(offset_of!(SYSTEM_PROCESS_INFORMATION, WorkingSetSize), 0x90);
        assert_eq!(offset_of!(SYSTEM_PROCESS_INFORMATION, PrivatePageCount), 0xC8);
        assert_eq!(size_of::<SYSTEM_THREAD_INFORMATION>(), 0x50);
        assert_eq!(size_of::<SYSTEM_EXTENDED_THREAD_INFORMATION>(), 0x88);
        assert_eq!(size_of::<SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION>(), 0x30);
        assert_eq!(size_of::<SYSTEM_HANDLE_TABLE_ENTRY_INFO_EX>(), 0x28);
        assert_eq!(size_of::<PROCESS_HANDLE_TABLE_ENTRY_INFO>(), 0x28);
        assert_eq!(size_of::<PROCESS_BASIC_INFORMATION>(), 0x30);
    }

    #[test]
    fn maps_device_paths() {
        let m = DeviceMap(vec![("\\Device\\HarddiskVolume1".into(), "D:".into()), ("\\Device\\HarddiskVolume12".into(), "C:".into())]);
        assert_eq!(m.to_dos("\\Device\\HarddiskVolume12\\a"), "C:\\a");
        assert_eq!(m.to_dos("\\Device\\HarddiskVolume1\\a"), "D:\\a");
        assert_eq!(m.to_dos("\\Device\\Other"), "\\Device\\Other");
    }
}
