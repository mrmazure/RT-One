//! Priorité du son sur tout le reste : lecteur, mélange, traitement et encodeurs passent avant l'écran, les mesures
//! de fichiers et les autres logiciels de l'ordinateur.
//!
//! Aucun réglage n'est indispensable : si le système en refuse un, RT One continue avec la priorité ordinaire.

use std::cell::Cell;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

thread_local! {
    static DONE: Cell<bool> = const { Cell::new(false) };
}

/// Au démarrage, sur le fil principal, qui décide aussi des enchaînements : le système ne doit ni ralentir ni
/// endormir RT One quand sa fenêtre est réduite ou cachée.
pub fn process() {
    sys::process();
}

/// Ce fil fabrique le son à l'heure : rien ne doit passer avant lui.
pub fn realtime() {
    if !DONE.replace(true) {
        sys::realtime();
    }
}

/// Pareil, dans le fil d'une carte son. Appelé à chaque paquet, il n'agit que la première fois.
pub fn card() {
    // Sur Mac, le système donne déjà à ce fil les délais exacts de la carte : ne pas les remplacer.
    if !cfg!(target_os = "macos") {
        realtime();
    }
}

/// Ce fil transporte le son vers un encodeur ou un serveur.
pub fn high() {
    if !DONE.replace(true) {
        sys::high();
    }
}

/// Travail de fond (mesures, index, archives) : il laisse la place au son.
pub fn low() {
    sys::low();
}

/// Un ffmpeg qui encode l'antenne vient de démarrer. (Windows : sa priorité est donnée à son lancement.)
pub fn encoder(_pid: u32) {
    #[cfg(target_os = "linux")]
    sys::encoder(_pid);
}

/// Note au journal un retard du son, toutes les 10 s au plus, sans faire attendre le fil qui l'appelle.
pub fn late(what: &'static str, by: Duration) {
    static LAST: AtomicU64 = AtomicU64::new(0);
    let now = chrono::Utc::now().timestamp().max(0) as u64;
    let last = LAST.load(Ordering::Relaxed);
    if now.abs_diff(last) >= 10 && LAST.compare_exchange(last, now, Ordering::Relaxed, Ordering::Relaxed).is_ok() {
        std::thread::spawn(move || crate::logger::log("WARN", &format!("{what} ({:.1} s)", by.as_secs_f64())));
    }
}

#[cfg(windows)]
mod sys {
    use windows_sys::Win32::System::Threading::*;

    pub fn process() {
        unsafe {
            let me = GetCurrentProcess();
            // Le son est bien au-dessus (fils « temps réel »), les travaux de fond au niveau des autres logiciels.
            SetPriorityClass(me, ABOVE_NORMAL_PRIORITY_CLASS);
            // Windows 11 ralentit un programme réduit et rend ses attentes imprécises. Windows 10 ne connaît que le premier réglage.
            for mask in [PROCESS_POWER_THROTTLING_EXECUTION_SPEED | PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION, PROCESS_POWER_THROTTLING_EXECUTION_SPEED] {
                let s = PROCESS_POWER_THROTTLING_STATE { Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION, ControlMask: mask, StateMask: 0 };
                if SetProcessInformation(me, ProcessPowerThrottling, (&s as *const PROCESS_POWER_THROTTLING_STATE).cast(), std::mem::size_of_val(&s) as u32) != 0 {
                    break;
                }
            }
        }
    }

    pub fn realtime() {
        let task: Vec<u16> = "Pro Audio\0".encode_utf16().collect();
        let mut index = 0;
        unsafe {
            SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL);
            // Service multimédia de Windows, réservé au son : au-dessus de tout programme ordinaire.
            AvSetMmThreadCharacteristicsW(task.as_ptr(), &mut index);
        }
    }

    pub fn high() {
        unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL) };
    }

    pub fn low() {
        unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_LOWEST) };
    }
}

#[cfg(target_os = "macos")]
mod sys {
    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};
    use objc2_foundation::NSString;

    pub fn process() {
        // NSActivityUserInitiatedAllowingIdleSystemSleep | NSActivityLatencyCritical : ni « App Nap », ni attentes
        // regroupées. La mise en veille de l'ordinateur reste celle de ses réglages.
        const OPTIONS: u64 = 0x00EF_FFFF | 0xFF_0000_0000;
        let why = NSString::from_str("Diffusion radio en cours");
        // SAFETY: méthode de NSProcessInfo (NSActivityOptions, NSString), appelable de tout fil.
        unsafe {
            let info: Retained<AnyObject> = msg_send![class!(NSProcessInfo), processInfo];
            let activity: Retained<AnyObject> = msg_send![&*info, beginActivityWithOptions: OPTIONS, reason: &*why];
            // Vaut jusqu'à la fin du programme.
            std::mem::forget(activity);
        }
    }

    #[repr(C)]
    #[derive(Default)]
    struct Timebase {
        numer: u32,
        denom: u32,
    }

    /// `thread_time_constraint_policy`, en unités de l'horloge du processeur.
    #[repr(C)]
    struct Constraint {
        period: u32,
        computation: u32,
        constraint: u32,
        preemptible: i32,
    }

    extern "C" {
        fn mach_timebase_info(info: *mut Timebase) -> i32;
        fn pthread_self() -> *mut std::ffi::c_void;
        fn pthread_mach_thread_np(t: *mut std::ffi::c_void) -> u32;
        fn thread_policy_set(thread: u32, flavor: u32, info: *mut i32, count: u32) -> i32;
        fn pthread_set_qos_class_self_np(class: u32, relative: i32) -> i32;
    }

    const USER_INTERACTIVE: u32 = 0x21;
    const UTILITY: u32 = 0x11;

    /// Même classe que le fil d'une carte son : jusqu'à 8 ms de calcul, à finir en 20 ms.
    pub fn realtime() {
        const THREAD_TIME_CONSTRAINT_POLICY: u32 = 2;
        let mut t = Timebase::default();
        let ok = unsafe {
            mach_timebase_info(&mut t) == 0 && t.numer > 0 && {
                let ms = |n: u64| (n * 1_000_000 * t.denom as u64 / t.numer as u64) as u32;
                let mut c = Constraint { period: ms(20), computation: ms(8), constraint: ms(20), preemptible: 1 };
                thread_policy_set(pthread_mach_thread_np(pthread_self()), THREAD_TIME_CONSTRAINT_POLICY, (&mut c as *mut Constraint).cast(), 4) == 0
            }
        };
        if !ok {
            high();
        }
    }

    pub fn high() {
        unsafe { pthread_set_qos_class_self_np(USER_INTERACTIVE, 0) };
    }

    pub fn low() {
        unsafe { pthread_set_qos_class_self_np(UTILITY, 0) };
    }
}

#[cfg(target_os = "linux")]
mod sys {
    use std::process::{Command, Stdio};
    use std::time::Duration;

    /// Le mieux que RealtimeKit accorde sans droits particuliers.
    const NICE: i32 = -15;

    fn tid() -> u32 {
        unsafe { libc::syscall(libc::SYS_gettid) as u32 }
    }

    fn nice(tid: u32, n: i32) -> bool {
        unsafe { libc::setpriority(libc::PRIO_PROCESS, tid as _, n) == 0 }
    }

    /// Demande à RealtimeKit, présent sur les Linux de bureau, ce que le système refuse à un programme ordinaire.
    fn ask(pid: u32, tid: u32) {
        let (pid, tid, n) = (pid.to_string(), tid.to_string(), NICE.to_string());
        const KIT: &str = "org.freedesktop.RealtimeKit1";
        let _ = Command::new("busctl")
            .args(["--system", "--", "call", KIT, "/org/freedesktop/RealtimeKit1", KIT, "MakeThreadHighPriorityWithPID", "tti", &pid, &tid, &n])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }

    pub fn process() {
        high();
    }

    pub fn realtime() {
        let p = libc::sched_param { sched_priority: 10 };
        if unsafe { libc::sched_setscheduler(0, libc::SCHED_RR | libc::SCHED_RESET_ON_FORK, &p) } != 0 {
            high();
        }
    }

    pub fn high() {
        let id = tid();
        if !nice(id, NICE) {
            std::thread::spawn(move || ask(std::process::id(), id));
        }
    }

    pub fn low() {
        nice(tid(), 10);
    }

    /// Tous les fils de ce ffmpeg, une fois qu'il les a créés.
    pub fn encoder(pid: u32) {
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(1));
            let all = std::fs::read_dir(format!("/proc/{pid}/task")).into_iter().flatten().flatten();
            for t in all.filter_map(|e| e.file_name().to_str()?.parse().ok()).take(8) {
                if !nice(t, NICE) {
                    ask(pid, t);
                }
            }
        });
    }
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
mod sys {
    pub fn process() {}
    pub fn realtime() {}
    pub fn high() {}
    pub fn low() {}
}

#[cfg(all(test, windows))]
mod tests {
    use windows_sys::Win32::System::Threading::*;

    #[test]
    fn le_son_passe_devant() {
        let level = |f: fn()| std::thread::spawn(move || (f(), unsafe { GetThreadPriority(GetCurrentThread()) }).1).join().unwrap();
        let (sound, normal, back) = (level(super::high), level(|| ()), level(super::low));
        assert!(sound > normal && normal > back, "{sound} {normal} {back}");
        let mmcss = std::thread::spawn(|| {
            let task: Vec<u16> = "Pro Audio\0".encode_utf16().collect();
            let mut i = 0;
            !unsafe { AvSetMmThreadCharacteristicsW(task.as_ptr(), &mut i) }.is_null()
        });
        assert!(mmcss.join().unwrap(), "service multimédia refusé");
        super::process();
        assert_eq!(unsafe { GetPriorityClass(GetCurrentProcess()) }, ABOVE_NORMAL_PRIORITY_CLASS);
    }
}
