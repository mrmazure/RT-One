//! Le micro est-il permis à ce programme ?
//!
//! Sous macOS, un micro refusé s'ouvre comme un autre, mais ne donne que du silence, sans aucune erreur.
//! Même fichier dans RT One et RT Link.

/// Ce qu'il faut dire si le système refuse le micro. Rien tant qu'il n'a pas encore posé la question : il la pose à
/// l'ouverture de la carte.
pub fn refused() -> Option<&'static str> {
    denied().then_some(t!("macOS refuse le micro à ce programme : autorisez-le dans Réglages Système > Confidentialité et sécurité > Microphone, puis relancez-le"))
}

#[cfg(not(target_os = "macos"))]
fn denied() -> bool {
    false
}

#[cfg(target_os = "macos")]
fn denied() -> bool {
    use objc2::msg_send;
    use objc2::runtime::{AnyClass, AnyObject};
    #[link(name = "AVFoundation", kind = "framework")]
    extern "C" {
        static AVMediaTypeAudio: *const AnyObject;
    }
    let Some(device) = AnyClass::get(c"AVCaptureDevice") else { return false };
    // SAFETY: simple question au système, permise depuis n'importe quel fil.
    let status: isize = unsafe { msg_send![device, authorizationStatusForMediaType: AVMediaTypeAudio] };
    // 0 : pas encore demandé, 1 : interdit par l'administrateur, 2 : refusé, 3 : accordé.
    status == 1 || status == 2
}
