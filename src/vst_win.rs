//! Ce que l'hôte VST3 demande à Windows : fichiers, tâche « vst-host » et fenêtres.

use super::*;
use std::os::windows::ffi::OsStrExt;
use std::ptr::null;
use std::sync::OnceLock;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{GetStockObject, BLACK_BRUSH};
use windows_sys::Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryExW, LOAD_WITH_ALTERED_SEARCH_PATH};
use windows_sys::Win32::System::Ole::OleInitialize;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
use windows_sys::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

pub const VIEW_TYPE: vst3::Steinberg::FIDString = vst3::Steinberg::kPlatformTypeHWND;

fn wide(s: &std::ffi::OsStr) -> Vec<u16> {
    s.encode_wide().chain(Some(0)).collect()
}

// ---------------------------------------------------------------- Tâche

static HOST_THREAD: OnceLock<()> = OnceLock::new();

/// L'hôte passe de lui-même toutes les 15 ms : il suffit qu'il soit lancé.
pub fn wake() {
    HOST_THREAD.get_or_init(|| {
        let _ = std::thread::Builder::new().name("vst-host".into()).spawn(|| unsafe {
            OleInitialize(null());
            loop {
                let mut m: MSG = std::mem::zeroed();
                while PeekMessageW(&mut m, null_mut(), 0, 0, PM_REMOVE) != 0 {
                    TranslateMessage(&m);
                    DispatchMessageW(&m);
                }
                tick();
                MsgWaitForMultipleObjects(0, null(), 0, 15, QS_ALLINPUT);
            }
        });
    });
}

pub fn started() -> bool {
    HOST_THREAD.get().is_some()
}

pub fn finish(done: Receiver<()>) {
    if done.recv_timeout(Duration::from_secs(5)).is_err() {
        // Un plugin bloqué garderait le programme en mémoire : on sort sans lui demander son avis.
        crate::logger::log("ERROR", "Un plugin VST ne répond plus : fermeture forcée");
        unsafe { TerminateProcess(GetCurrentProcess(), 0) };
    }
}

// ---------------------------------------------------------------- Fichiers

pub fn pick(key: &str, go: bool) -> Option<PathBuf> {
    crate::pick::new(key).add_filter(t!("Plugins VST"), &["vst3"]).file(go)
}

/// Un `.vst3` peut être un dossier : le vrai module est à l'intérieur.
pub fn module_file(path: &Path) -> Option<PathBuf> {
    Some(if path.is_dir() { path.join("Contents").join("x86_64-win").join(path.file_name()?) } else { path.to_path_buf() })
}

/// Thimeo ne signe pas ses plugins Windows : on lit l'éditeur et le produit dans la fiche du fichier.
pub fn is_stereo_tool(_bundle: &Path, file: &Path) -> bool {
    let is = |key, want: &str| version_text(file, key).is_some_and(|v| v.contains(want));
    is("CompanyName", "Thimeo") && is("ProductName", "Stereo Tool")
}

/// Un texte de la fiche « Détails » d'un fichier, dans sa première langue.
fn version_text(file: &Path, key: &str) -> Option<String> {
    let name = wide(file.as_os_str());
    unsafe {
        let n = GetFileVersionInfoSizeW(name.as_ptr(), null_mut());
        if n == 0 {
            return None;
        }
        let mut data = vec![0u8; n as usize];
        if GetFileVersionInfoW(name.as_ptr(), 0, n, data.as_mut_ptr() as *mut c_void) == 0 {
            return None;
        }
        let get = |q: &str| {
            let (mut p, mut len) = (null_mut(), 0u32);
            let ok = VerQueryValueW(data.as_ptr() as *const c_void, wide(q.as_ref()).as_ptr(), &mut p, &mut len) != 0;
            (ok && !p.is_null() && len > 0).then_some((p as *const u16, len as usize))
        };
        let (lang, _) = get("\\VarFileInfo\\Translation").filter(|l| l.1 >= 4)?;
        let (p, len) = get(&format!("\\StringFileInfo\\{:04x}{:04x}\\{key}", lang.read_unaligned(), lang.add(1).read_unaligned()))?;
        // Rien n'assure que Windows range ces textes à une adresse paire.
        let text: Vec<u16> = (0..len).map(|i| p.add(i).read_unaligned()).collect();
        Some(String::from_utf16_lossy(&text).trim_end_matches('\0').to_string())
    }
}

/// Architecture d'un module Windows (champ `Machine` de l'en-tête PE).
fn machine(file: &Path) -> Option<u16> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(file).ok()?;
    let mut b = [0u8; 4];
    f.seek(SeekFrom::Start(0x3c)).ok()?;
    f.read_exact(&mut b).ok()?;
    f.seek(SeekFrom::Start(u32::from_le_bytes(b) as u64)).ok()?;
    let mut h = [0u8; 6];
    f.read_exact(&mut h).ok()?;
    (&h[..4] == b"PE\0\0").then(|| u16::from_le_bytes([h[4], h[5]]))
}

pub fn check_module(file: &Path) -> Result<(), String> {
    match machine(file) {
        Some(0x8664) => Ok(()),
        Some(0x14c) => Err(t!("Plugin 32 bits : RT One est un programme 64 bits, choisissez la version 64 bits de ce plugin").into()),
        _ => Err(t!("Ce fichier n'est pas un plugin Windows 64 bits").into()),
    }
}

thread_local! {
    /// Modules déjà initialisés. Ils restent chargés : les décharger est risqué avec bien des plugins.
    static MODULES: RefCell<HashMap<PathBuf, usize>> = RefCell::default();
}

/// Charge le module et rend sa fabrique VST3.
pub fn factory(p: &Allowed) -> Result<*mut c_void, String> {
    let module = unsafe { LoadLibraryExW(wide(p.file.as_os_str()).as_ptr(), null_mut(), LOAD_WITH_ALTERED_SEARCH_PATH) };
    if module.is_null() {
        return Err(tf!("Chargement impossible : {}", std::io::Error::last_os_error()));
    }
    let sym = |n: &CStr| unsafe { GetProcAddress(module, n.as_ptr() as *const u8) };
    let get = sym(c"GetPluginFactory").ok_or(t!("Ce fichier ne contient pas de plugin VST3"))?;
    if MODULES.with(|m| m.borrow_mut().insert(p.file.clone(), module as usize).is_none()) {
        if let Some(init) = sym(c"InitDll") {
            let init: extern "system" fn() -> bool = unsafe { std::mem::transmute(init) };
            init();
        }
    }
    Ok(unsafe { std::mem::transmute::<_, extern "system" fn() -> *mut c_void>(get)() })
}

// ---------------------------------------------------------------- Fenêtre

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_CLOSE => {
            on_close(hwnd as usize);
            0
        }
        WM_SIZE if w as u32 != SIZE_MINIMIZED => {
            on_size(hwnd as usize, (l & 0xffff) as i32, ((l >> 16) & 0xffff) as i32);
            0
        }
        _ => DefWindowProcW(hwnd, msg, w, l),
    }
}

pub struct Window(HWND);

impl Window {
    pub fn new(title: &str, resizable: bool) -> Option<Self> {
        let class = wide("RTOneVst".as_ref());
        let title = wide(title.as_ref());
        let hwnd = unsafe {
            let hinst = GetModuleHandleW(null());
            // Sans effet si la classe existe déjà.
            let mut wc: WNDCLASSW = std::mem::zeroed();
            wc.lpfnWndProc = Some(wnd_proc);
            wc.hInstance = hinst;
            wc.hCursor = LoadCursorW(null_mut(), IDC_ARROW);
            wc.hbrBackground = GetStockObject(BLACK_BRUSH);
            wc.lpszClassName = class.as_ptr();
            RegisterClassW(&wc);
            let mut style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_CLIPCHILDREN;
            if resizable {
                style |= WS_THICKFRAME | WS_MAXIMIZEBOX;
            }
            CreateWindowExW(0, class.as_ptr(), title.as_ptr(), style, CW_USEDEFAULT, CW_USEDEFAULT, 800, 600, null_mut(), null_mut(), hinst, null())
        };
        (!hwnd.is_null()).then_some(Window(hwnd))
    }

    pub fn key(&self) -> usize {
        self.0 as usize
    }

    /// Ce que le plugin reçoit pour y poser son interface.
    pub fn parent(&self) -> *mut c_void {
        self.0
    }

    pub fn scale(&self) -> f32 {
        unsafe { GetDpiForWindow(self.0) as f32 / 96.0 }
    }

    /// Donne à la fenêtre la place exacte de l'interface du plugin.
    pub fn set_size(&self, w: i32, h: i32) {
        unsafe {
            let mut r = RECT { left: 0, top: 0, right: w, bottom: h };
            let style = GetWindowLongPtrW(self.0, GWL_STYLE) as u32;
            AdjustWindowRectExForDpi(&mut r, style, 0, 0, GetDpiForWindow(self.0));
            SetWindowPos(self.0, null_mut(), 0, 0, r.right - r.left, r.bottom - r.top, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
        }
    }

    pub fn show(&self) {
        unsafe {
            if cfg!(test) {
                ShowWindow(self.0, SW_SHOWNOACTIVATE);
            } else {
                ShowWindow(self.0, SW_SHOW);
                SetForegroundWindow(self.0);
            }
        }
    }

    pub fn front(&self) {
        unsafe {
            if IsIconic(self.0) != 0 {
                ShowWindow(self.0, SW_RESTORE);
            }
            SetForegroundWindow(self.0);
        }
    }

    pub fn destroy(&self) {
        unsafe { DestroyWindow(self.0) };
    }
}
