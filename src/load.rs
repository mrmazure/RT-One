//! Charge de l'ordinateur entier (processeur et mémoire), affichée dans la barre d'état.
//! Un ou deux appels système toutes les 2 s : le coût est négligeable.

use std::time::{Duration, Instant};

const EVERY: Duration = Duration::from_secs(2);

/// Temps du processeur depuis le démarrage, tous cœurs confondus : (occupé, total).
type Times = (u64, u64);

#[derive(Default)]
pub struct Load {
    /// Processeur utilisé (%), en moyenne depuis le relevé précédent.
    pub cpu: Option<f32>,
    /// Mémoire vive (octets) : utilisée, totale.
    pub ram: Option<(u64, u64)>,
    last: Option<Times>,
    read: Option<Instant>,
}

impl Load {
    /// Relève la charge, au plus toutes les 2 s.
    pub fn tick(&mut self) {
        if self.read.is_some_and(|t| t.elapsed() < EVERY) {
            return;
        }
        self.read = Some(Instant::now());
        let now = sys::times();
        self.cpu = self.last.zip(now).and_then(|(a, b)| percent(a, b));
        self.last = now;
        self.ram = sys::memory().filter(|m| m.1 > 0);
    }

    pub fn ram_percent(&self) -> Option<f32> {
        self.ram.map(|(used, total)| (used as f64 / total as f64 * 100.0) as f32)
    }
}

fn percent(a: Times, b: Times) -> Option<f32> {
    let total = b.1.checked_sub(a.1).filter(|t| *t > 0)?;
    Some((b.0.saturating_sub(a.0) as f64 / total as f64 * 100.0).min(100.0) as f32)
}

#[cfg(windows)]
mod sys {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    use windows_sys::Win32::System::Threading::GetSystemTimes;

    pub fn times() -> Option<super::Times> {
        let zero = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
        let (mut idle, mut kernel, mut user) = (zero, zero, zero);
        if unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) } == 0 {
            return None;
        }
        let n = |t: FILETIME| (t.dwHighDateTime as u64) << 32 | t.dwLowDateTime as u64;
        // Le temps « noyau » de Windows contient déjà le temps inactif.
        let total = n(kernel) + n(user);
        Some((total.saturating_sub(n(idle)), total))
    }

    pub fn memory() -> Option<(u64, u64)> {
        let mut m: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
        m.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
        (unsafe { GlobalMemoryStatusEx(&mut m) } != 0).then(|| (m.ullTotalPhys.saturating_sub(m.ullAvailPhys), m.ullTotalPhys))
    }
}

#[cfg(target_os = "macos")]
mod sys {
    use std::ffi::{c_char, c_int, c_void};
    use std::sync::OnceLock;

    extern "C" {
        fn mach_host_self() -> u32;
        fn host_statistics(host: u32, flavor: c_int, info: *mut c_int, count: *mut u32) -> c_int;
        fn host_statistics64(host: u32, flavor: c_int, info: *mut c_int, count: *mut u32) -> c_int;
        fn sysctlbyname(name: *const c_char, old: *mut c_void, len: *mut usize, new: *mut c_void, new_len: usize) -> c_int;
        fn getpagesize() -> c_int;
    }

    /// Demandé une seule fois : chaque appel prend une référence de plus.
    fn host() -> u32 {
        static HOST: OnceLock<u32> = OnceLock::new();
        *HOST.get_or_init(|| unsafe { mach_host_self() })
    }

    pub fn times() -> Option<super::Times> {
        const HOST_CPU_LOAD_INFO: c_int = 3;
        // Utilisateur, système, inactif, « nice ».
        let mut t = [0u32; 4];
        let mut n = 4;
        if unsafe { host_statistics(host(), HOST_CPU_LOAD_INFO, t.as_mut_ptr().cast(), &mut n) } != 0 {
            return None;
        }
        let busy = t[0] as u64 + t[1] as u64 + t[3] as u64;
        Some((busy, busy + t[2] as u64))
    }

    /// Même calcul que « Mémoire utilisée » du Moniteur d'activité : applications, réservée et compressée.
    pub fn memory() -> Option<(u64, u64)> {
        const HOST_VM_INFO64: c_int = 4;
        // `vm_statistics64`, vue comme 38 entiers de 32 bits (alignée sur 8 octets).
        let mut raw = [0u64; 19];
        let mut n = 38;
        if unsafe { host_statistics64(host(), HOST_VM_INFO64, raw.as_mut_ptr().cast(), &mut n) } != 0 {
            return None;
        }
        let v: [u32; 38] = unsafe { std::mem::transmute(raw) };
        let (wired, purgeable, compressed, internal) = (v[3] as u64, v[22] as u64, v[32] as u64, v[35] as u64);
        let mut total = 0u64;
        let mut len = 8usize;
        if unsafe { sysctlbyname(c"hw.memsize".as_ptr(), (&mut total as *mut u64).cast(), &mut len, std::ptr::null_mut(), 0) } != 0 {
            return None;
        }
        let used = (internal.saturating_sub(purgeable) + wired + compressed) * unsafe { getpagesize() } as u64;
        Some((used.min(total), total))
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod sys {
    pub fn times() -> Option<super::Times> {
        super::parse_stat(&std::fs::read_to_string("/proc/stat").ok()?)
    }
    pub fn memory() -> Option<(u64, u64)> {
        super::parse_meminfo(&std::fs::read_to_string("/proc/meminfo").ok()?)
    }
}

/// Première ligne de `/proc/stat` : utilisateur, nice, système, inactif, attente disque, irq, softirq, volé.
#[cfg(any(test, not(any(windows, target_os = "macos"))))]
fn parse_stat(s: &str) -> Option<Times> {
    let v: Vec<u64> = s.lines().next()?.strip_prefix("cpu ")?.split_whitespace().take(8).filter_map(|x| x.parse().ok()).collect();
    let total: u64 = v.iter().sum();
    let idle = v.get(3)? + v.get(4).unwrap_or(&0);
    Some((total - idle, total))
}

#[cfg(any(test, not(any(windows, target_os = "macos"))))]
fn parse_meminfo(s: &str) -> Option<(u64, u64)> {
    let get = |k: &str| s.lines().find_map(|l| l.strip_prefix(k)?.split_whitespace().next()?.parse::<u64>().ok()).map(|kb| kb * 1024);
    let total = get("MemTotal:")?;
    Some((total.saturating_sub(get("MemAvailable:")?), total))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lit_les_chiffres_de_linux() {
        let a = parse_stat("cpu  100 0 100 700 100 0 0 0 50 0\ncpu0 1 2 3 4\n").unwrap();
        let b = parse_stat("cpu  150 0 150 750 150 0 0 0 80 0\n").unwrap();
        assert_eq!((a, percent(a, b)), ((200, 1000), Some(50.0)));
        assert_eq!(percent(a, a), None);
        assert_eq!(parse_meminfo("MemTotal:       8000 kB\nMemFree:  100 kB\nMemAvailable:   6000 kB\n"), Some((2000 * 1024, 8000 * 1024)));
    }

    /// Sur cette machine : des valeurs plausibles, et une lecture qui ne coûte presque rien.
    #[test]
    fn lit_cet_ordinateur() {
        let a = sys::times().unwrap();
        std::thread::sleep(Duration::from_millis(300));
        let cpu = percent(a, sys::times().unwrap()).unwrap();
        let (used, total) = sys::memory().unwrap();
        assert!((0.0..=100.0).contains(&cpu) && used > 0 && used < total && total > 1 << 29);
        let t = Instant::now();
        (0..100).for_each(|_| _ = (sys::times(), sys::memory()));
        println!("CPU {cpu:.0} %, RAM {used} / {total}, lecture {:?}", t.elapsed() / 100);
        assert!(t.elapsed() < Duration::from_millis(500));
    }
}
