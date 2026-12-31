//! Mac : Pomme+Q, et « Quitter » dans le menu ou le Dock, ferment comme le bouton de la fenêtre.
//!
//! Sans cela, macOS arrête le programme aussitôt : ni question, ni dernière sauvegarde, ni arrêt des plugins.
//! Même fichier dans RT One et RT Link.

use egui::{ViewportCommand, ViewportId};
use objc2::ffi::class_addMethod;
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Imp, Sel};
use objc2::{class, msg_send, sel};
use std::sync::OnceLock;

static WINDOW: OnceLock<egui::Context> = OnceLock::new();

/// Réponse à `applicationShouldTerminate:` : 0 pour « non », la fenêtre principale s'en charge.
extern "C-unwind" fn should_terminate(_: &AnyObject, _: Sel, _: *mut AnyObject) -> usize {
    let Some(ctx) = WINDOW.get() else { return 1 };
    for cmd in [ViewportCommand::Minimized(false), ViewportCommand::Focus, ViewportCommand::Close] {
        ctx.send_viewport_cmd_to(ViewportId::ROOT, cmd);
    }
    ctx.request_repaint_of(ViewportId::ROOT);
    0
}

/// À appeler sur le fil principal, une fois la fenêtre créée. Faux si macOS n'a pas accepté.
pub fn install(ctx: &egui::Context) -> bool {
    if WINDOW.set(ctx.clone()).is_err() {
        return true;
    }
    // SAFETY: fil principal. La méthode ajoutée a la forme attendue (NSUInteger, self, _cmd, NSApplication), et
    // winit garde son délégué en vie tout le temps du programme.
    unsafe {
        let app: Retained<AnyObject> = msg_send![class!(NSApplication), sharedApplication];
        let delegate: Option<Retained<AnyObject>> = msg_send![&*app, delegate];
        let Some(delegate) = delegate else { return false };
        let imp = std::mem::transmute::<extern "C-unwind" fn(&AnyObject, Sel, *mut AnyObject) -> usize, Imp>(should_terminate);
        let class = delegate.class() as *const AnyClass as *mut AnyClass;
        let added = class_addMethod(class, sel!(applicationShouldTerminate:), imp, c"Q@:@".as_ptr()).as_bool();
        // Redonné à l'application, qui peut avoir noté ce que son délégué savait faire.
        let _: () = msg_send![&*app, setDelegate: &*delegate];
        added
    }
}
