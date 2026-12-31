//! Ce que l'hôte VST3 demande à macOS : fichiers, signature, tâche principale et fenêtres.
//!
//! macOS n'accepte les fenêtres que dans la tâche principale. L'hôte y passe par la file principale
//! du système, vidée entre deux images de l'interface.

use super::*;
use block2::RcBlock;
use core_foundation_sys::base::{kCFAllocatorDefault, CFRelease, CFTypeRef, OSStatus};
use core_foundation_sys::bundle::*;
use core_foundation_sys::error::{CFErrorCopyDescription, CFErrorRef};
use core_foundation_sys::string::{kCFStringEncodingUTF8, CFStringCreateWithBytes, CFStringGetCString, CFStringRef};
use core_foundation_sys::url::{CFURLCreateFromFileSystemRepresentation, CFURLGetFileSystemRepresentation, CFURLRef};
use objc2::rc::Retained;
use objc2::runtime::{NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{define_class, msg_send, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{NSApplication, NSBackingStoreType, NSModalResponse, NSModalResponseOK, NSOpenPanel, NSWindow, NSWindowDelegate, NSWindowStyleMask};
use objc2_foundation::{NSArray, NSNotification, NSPoint, NSRect, NSSize, NSString};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::ptr::null;

pub const VIEW_TYPE: vst3::Steinberg::FIDString = vst3::Steinberg::kPlatformTypeNSView;

// ---------------------------------------------------------------- Tâche

#[repr(C)]
struct DispatchQueue {
    _opaque: [u8; 0],
}

extern "C" {
    static _dispatch_main_q: DispatchQueue;
    fn dispatch_async_f(queue: *const DispatchQueue, context: *mut c_void, work: extern "C" fn(*mut c_void));
    fn dispatch_after_f(when: u64, queue: *const DispatchQueue, context: *mut c_void, work: extern "C" fn(*mut c_void));
    fn dispatch_time(when: u64, delta: i64) -> u64;
    fn _exit(code: i32) -> !;
}

static STARTED: AtomicBool = AtomicBool::new(false);
/// Un prochain passage est déjà prévu.
static PLANNED: AtomicBool = AtomicBool::new(false);

extern "C" fn pass(_: *mut c_void) {
    if tick() && !PLANNED.swap(true, Ordering::AcqRel) {
        unsafe { dispatch_after_f(dispatch_time(0, 15_000_000), &raw const _dispatch_main_q, null_mut(), planned) };
    }
}

extern "C" fn planned(c: *mut c_void) {
    PLANNED.store(false, Ordering::Release);
    pass(c);
}

pub fn wake() {
    STARTED.store(true, Ordering::Release);
    unsafe { dispatch_async_f(&raw const _dispatch_main_q, null_mut(), pass) };
}

pub fn started() -> bool {
    STARTED.load(Ordering::Acquire)
}

/// La file principale n'est plus vidée une fois l'interface fermée : dernier passage fait ici.
pub fn finish(done: Receiver<()>) {
    if MainThreadMarker::new().is_some() {
        tick();
    }
    if done.try_recv().is_err() {
        // Un plugin encore en marche pourrait bloquer la sortie : on sort sans lui demander son avis.
        unsafe { _exit(0) };
    }
}

// ---------------------------------------------------------------- Fichiers

/// Objet CoreFoundation ou Security, libéré tout seul.
struct Cf(CFTypeRef);

impl Cf {
    fn new(p: CFTypeRef) -> Option<Cf> {
        (!p.is_null()).then_some(Cf(p))
    }
}

impl Drop for Cf {
    fn drop(&mut self) {
        unsafe { CFRelease(self.0) };
    }
}

fn cf_string(s: &str) -> Option<Cf> {
    Cf::new(unsafe { CFStringCreateWithBytes(kCFAllocatorDefault, s.as_ptr(), s.len() as _, kCFStringEncodingUTF8, 0) } as CFTypeRef)
}

fn cf_url(p: &Path) -> Option<Cf> {
    let b = p.as_os_str().as_bytes();
    Cf::new(unsafe { CFURLCreateFromFileSystemRepresentation(kCFAllocatorDefault, b.as_ptr(), b.len() as _, 1) } as CFTypeRef)
}

/// Fenêtre de choix ouverte : pour quel bouton, et sa réponse (vide : annulée).
struct Asked {
    key: String,
    panel: Retained<NSOpenPanel>,
    done: Option<(Instant, Option<PathBuf>)>,
}

thread_local! {
    static ASKED: RefCell<Option<Asked>> = const { RefCell::new(None) };
}

/// Sous macOS un `.vst3` est un dossier, que la fenêtre habituelle ne laisse pas toujours choisir.
/// Jamais `runModal` : il arrête la tâche principale, donc les enchaînements, jusqu'à la fermeture de la fenêtre.
/// La réponse arrive quelques images plus tard, comme dans `pick.rs`.
pub fn pick(key: &str, go: bool) -> Option<PathBuf> {
    if go {
        ask(key);
    }
    let a = ASKED.with(|a| a.borrow_mut().take_if(|a| a.key == key && a.done.is_some()))?;
    let (at, path) = a.done?;
    // La page a été quittée entre-temps : une vieille réponse ne sert plus.
    path.filter(|_| at.elapsed() < Duration::from_secs(2))
}

fn ask(key: &str) {
    let Some(mtm) = MainThreadMarker::new() else { return };
    let open = ASKED.with(|a| a.borrow().as_ref().filter(|a| a.done.is_none()).map(|a| a.panel.clone()));
    if let Some(panel) = open {
        panel.makeKeyAndOrderFront(None);
        return;
    }
    let panel = NSOpenPanel::openPanel(mtm);
    panel.setCanChooseFiles(true);
    panel.setCanChooseDirectories(true);
    panel.setAllowsMultipleSelection(false);
    #[allow(deprecated)]
    panel.setAllowedFileTypes(Some(&NSArray::from_retained_slice(&[NSString::from_str("vst3")])));
    ASKED.with(|a| *a.borrow_mut() = Some(Asked { key: key.into(), panel: panel.clone(), done: None }));
    let answer = RcBlock::new(|response: NSModalResponse| {
        ASKED.with(|a| {
            if let Some(a) = a.borrow_mut().as_mut() {
                let path = (response == NSModalResponseOK).then(|| a.panel.URL()?.path()).flatten();
                a.done = Some((Instant::now(), path.map(|p| PathBuf::from(p.to_string()))));
            }
        });
    });
    match NSApplication::sharedApplication(mtm).mainWindow() {
        Some(w) => panel.beginSheetModalForWindow_completionHandler(&w, &answer),
        None => panel.beginWithCompletionHandler(&answer),
    }
}

/// Le programme désigné par la fiche du plugin : celui que `factory` chargera.
pub fn module_file(bundle: &Path) -> Option<PathBuf> {
    if !bundle.is_dir() {
        return None;
    }
    unsafe {
        let url = cf_url(bundle)?;
        let b = Cf::new(CFBundleCreate(kCFAllocatorDefault, url.0 as CFURLRef) as CFTypeRef)?;
        let exe = Cf::new(CFBundleCopyExecutableURL(b.0 as CFBundleRef) as CFTypeRef)?;
        let mut path = vec![0u8; 4096];
        if CFURLGetFileSystemRepresentation(exe.0 as CFURLRef, 1, path.as_mut_ptr(), path.len() as _) == 0 {
            return None;
        }
        path.truncate(path.iter().position(|c| *c == 0)?);
        Some(PathBuf::from(std::ffi::OsString::from_vec(path)))
    }
}

/// macOS dit lui-même, au chargement, si le plugin ne va pas à ce Mac.
pub fn check_module(_file: &Path) -> Result<(), String> {
    Ok(())
}

#[link(name = "Security", kind = "framework")]
extern "C" {
    fn SecStaticCodeCreateWithPath(path: CFURLRef, flags: u32, code: *mut CFTypeRef) -> OSStatus;
    fn SecRequirementCreateWithString(text: CFStringRef, flags: u32, requirement: *mut CFTypeRef) -> OSStatus;
    fn SecStaticCodeCheckValidity(code: CFTypeRef, flags: u32, requirement: CFTypeRef) -> OSStatus;
}

/// Signature intacte, délivrée par Apple à Thimeo Audio Technology B.V. (équipe 8Z2GPK5S3B) pour ce plugin.
/// Elle reste valable pour les prochaines versions.
pub fn is_stereo_tool(bundle: &Path, _file: &Path) -> bool {
    const THIMEO: &str = r#"anchor apple generic and identifier "com.soundaudioprocessing.www" and certificate leaf[subject.OU] = "8Z2GPK5S3B""#;
    const ALL_ARCHITECTURES: u32 = 1;
    let check = || unsafe {
        let (url, text) = (cf_url(bundle)?, cf_string(THIMEO)?);
        let (mut code, mut rule) = (null(), null());
        if SecStaticCodeCreateWithPath(url.0 as CFURLRef, 0, &mut code) != 0 {
            return None;
        }
        let code = Cf::new(code)?;
        if SecRequirementCreateWithString(text.0 as CFStringRef, 0, &mut rule) != 0 {
            return None;
        }
        let rule = Cf::new(rule)?;
        Some(SecStaticCodeCheckValidity(code.0, ALL_ARCHITECTURES, rule.0) == 0)
    };
    check().unwrap_or(false)
}

thread_local! {
    /// Plugins déjà initialisés. Ils restent chargés : les décharger est risqué avec bien des plugins.
    static MODULES: RefCell<HashMap<PathBuf, usize>> = RefCell::default();
}

/// Charge le plugin et rend sa fabrique VST3.
pub fn factory(p: &Allowed) -> Result<*mut c_void, String> {
    let bundle = match MODULES.with(|m| m.borrow().get(&p.bundle).copied()) {
        Some(b) => b as CFBundleRef,
        None => open_bundle(&p.bundle)?,
    };
    let get = function(bundle, "GetPluginFactory").ok_or(t!("Ce fichier ne contient pas de plugin VST3"))?;
    Ok(unsafe { std::mem::transmute::<*const c_void, extern "C" fn() -> *mut c_void>(get)() })
}

fn function(bundle: CFBundleRef, name: &str) -> Option<*const c_void> {
    let name = cf_string(name)?;
    let f = unsafe { CFBundleGetFunctionPointerForName(bundle, name.0 as CFStringRef) } as *const c_void;
    (!f.is_null()).then_some(f)
}

fn open_bundle(path: &Path) -> Result<CFBundleRef, String> {
    let url = cf_url(path).ok_or_else(|| tf!("Fichier VST introuvable : {}", path.display()))?;
    unsafe {
        let b = Cf::new(CFBundleCreate(kCFAllocatorDefault, url.0 as CFURLRef) as CFTypeRef).ok_or(t!("Ce fichier ne contient pas de plugin VST3"))?;
        let bundle = b.0 as CFBundleRef;
        let mut err: CFErrorRef = null_mut();
        if CFBundleLoadExecutableAndReturnError(bundle, &mut err) == 0 {
            return Err(tf!("Chargement impossible : {}", error_text(err)));
        }
        let enter = function(bundle, "bundleEntry").ok_or(t!("Ce fichier ne contient pas de plugin VST3"))?;
        if !std::mem::transmute::<*const c_void, extern "C" fn(CFBundleRef) -> bool>(enter)(bundle) {
            return Err(t!("Le plugin VST3 a refusé de démarrer").into());
        }
        // Gardé jusqu'à la fin du programme.
        std::mem::forget(b);
        MODULES.with(|m| m.borrow_mut().insert(path.to_path_buf(), bundle as usize));
        Ok(bundle)
    }
}

unsafe fn error_text(err: CFErrorRef) -> String {
    let text = Cf::new(err as CFTypeRef).and_then(|e| {
        let d = Cf::new(CFErrorCopyDescription(e.0 as CFErrorRef) as CFTypeRef)?;
        let mut b = [0 as c_char; 2048];
        (CFStringGetCString(d.0 as CFStringRef, b.as_mut_ptr(), b.len() as _, kCFStringEncodingUTF8) != 0).then(|| text(&b))
    });
    text.unwrap_or_else(|| "macOS".into())
}

// ---------------------------------------------------------------- Fenêtre

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "RTOneVstWindowDelegate"]
    struct Delegate;

    unsafe impl NSObjectProtocol for Delegate {}

    unsafe impl NSWindowDelegate for Delegate {
        #[unsafe(method(windowShouldClose:))]
        fn should_close(&self, window: &NSWindow) -> bool {
            on_close(window as *const NSWindow as usize);
            false
        }

        #[unsafe(method(windowDidResize:))]
        fn did_resize(&self, note: &NSNotification) {
            let Some(window) = note.object().and_then(|o| o.downcast::<NSWindow>().ok()) else { return };
            if let Some(view) = window.contentView() {
                let s = view.frame().size;
                on_size(Retained::as_ptr(&window) as usize, s.width.round() as i32, s.height.round() as i32);
            }
        }
    }
);

pub struct Window {
    window: Retained<NSWindow>,
    /// La fenêtre ne retient pas son délégué.
    _delegate: Retained<Delegate>,
}

impl Window {
    pub fn new(title: &str, resizable: bool) -> Option<Self> {
        let mtm = MainThreadMarker::new()?;
        let mut style = NSWindowStyleMask::Titled | NSWindowStyleMask::Closable | NSWindowStyleMask::Miniaturizable;
        if resizable {
            style |= NSWindowStyleMask::Resizable;
        }
        let rect = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(800.0, 600.0));
        let window = unsafe { NSWindow::initWithContentRect_styleMask_backing_defer(NSWindow::alloc(mtm), rect, style, NSBackingStoreType::Buffered, false) };
        // `Retained` s'en charge.
        unsafe { window.setReleasedWhenClosed(false) };
        window.setTitle(&NSString::from_str(title));
        let delegate: Retained<Delegate> = unsafe { msg_send![Delegate::alloc(mtm), init] };
        window.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        Some(Window { window, _delegate: delegate })
    }

    pub fn key(&self) -> usize {
        Retained::as_ptr(&self.window) as usize
    }

    /// Ce que le plugin reçoit pour y poser son interface.
    pub fn parent(&self) -> *mut c_void {
        self.window.contentView().map_or(null_mut(), |v| Retained::as_ptr(&v) as *mut c_void)
    }

    /// Donne à la fenêtre la place exacte de l'interface du plugin, sans déplacer son coin haut gauche.
    pub fn set_size(&self, w: i32, h: i32) {
        let f = self.window.frame();
        let top = NSPoint::new(f.origin.x, f.origin.y + f.size.height);
        self.window.setContentSize(NSSize::new(w as f64, h as f64));
        self.window.setFrameTopLeftPoint(top);
    }

    pub fn show(&self) {
        self.window.center();
        self.window.makeKeyAndOrderFront(None);
    }

    pub fn front(&self) {
        if self.window.isMiniaturized() {
            self.window.deminiaturize(None);
        }
        self.window.makeKeyAndOrderFront(None);
    }

    pub fn destroy(&self) {
        self.window.setDelegate(None);
        self.window.close();
    }
}
