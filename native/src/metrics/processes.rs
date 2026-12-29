//! 硬件监测详情扩展：Top-N 内存占用进程排行 + 系统磁盘容量探测。
//! 仅在监测面板展开（Eco-Telemetry 详情模式）时按需采集，关闭面板零 CPU/句柄开销。
use windows::{
    Win32::{
        Foundation::CloseHandle,
        Storage::FileSystem::GetDiskFreeSpaceExW,
        System::{
            Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
                TH32CS_SNAPPROCESS,
            },
            ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS},
            Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION},
        },
    },
    core::HSTRING,
};

#[derive(Clone, Debug)]
#[allow(dead_code)]
pub struct ProcEntry {
    pub pid: u32,
    pub name: String,
    pub mem_mb: u32,
}

#[derive(Clone, Copy, Debug)]
pub struct DiskUsage {
    pub letter: char,
    pub used_gb: f64,
    pub total_gb: f64,
}

/// 采集当前内存占用最高的 Top-N 进程（聚合同名或直接按进程工作集降序）。
pub fn top_memory_processes(limit: usize) -> Vec<ProcEntry> {
    let mut list = Vec::new();
    if limit == 0 {
        return list;
    }
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return list;
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut top: Vec<(u32, u32, [u16; 260])> = Vec::with_capacity(limit + 1);
        if Process32FirstW(snap, &mut entry).is_ok() {
            loop {
                let pid = entry.th32ProcessID;
                if pid > 4
                    && let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid)
                {
                    let mut pmc = PROCESS_MEMORY_COUNTERS {
                        cb: size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
                        ..Default::default()
                    };
                    if GetProcessMemoryInfo(
                        h,
                        &mut pmc,
                        size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
                    )
                    .is_ok()
                    {
                        let mem_mb = (pmc.WorkingSetSize / (1024 * 1024)) as u32;
                        if mem_mb >= 10 && (top.len() < limit || top.last().is_some_and(|t| mem_mb > t.0)) {
                            top.push((mem_mb, pid, entry.szExeFile));
                            top.sort_by(|a, b| b.0.cmp(&a.0));
                            top.truncate(limit);
                        }
                    }
                    let _ = CloseHandle(h);
                }
                if Process32NextW(snap, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
        for (mem_mb, pid, raw) in top {
            let end = raw.iter().position(|&c| c == 0).unwrap_or(raw.len());
            let name = String::from_utf16_lossy(&raw[..end]);
            list.push(ProcEntry { pid, name, mem_mb });
        }
    }
    list
}

/// 查询系统主盘（如 C:\）可用与总容量。
pub fn system_disk_usage() -> Option<DiskUsage> {
    let drive = std::env::var("SystemDrive")
        .ok()
        .and_then(|s| s.chars().next())
        .unwrap_or('C');
    let root = HSTRING::from(format!("{drive}:\\"));
    let (mut avail, mut total, mut free) = (0u64, 0u64, 0u64);
    unsafe {
        GetDiskFreeSpaceExW(&root, Some(&mut avail), Some(&mut total), Some(&mut free)).ok()?;
    }
    if total == 0 {
        return None;
    }
    let gb = 1024. * 1024. * 1024.;
    Some(DiskUsage {
        letter: drive,
        used_gb: (total.saturating_sub(free)) as f64 / gb,
        total_gb: total as f64 / gb,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queries_system_disk_and_top_processes() {
        let disk = system_disk_usage().expect("系统盘容量应可读");
        assert!(disk.total_gb > 1. && disk.used_gb <= disk.total_gb + 0.1);
        let procs = top_memory_processes(5);
        assert!(procs.len() <= 5);
        for w in procs.windows(2) {
            assert!(w[0].mem_mb >= w[1].mem_mb);
        }
    }
}
