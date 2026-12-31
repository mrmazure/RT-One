//! Verrous partagés entre fils.

use std::sync::{Mutex, MutexGuard};

pub trait Whole<T> {
    /// Prend le verrou, même après la panique d'un autre fil : une erreur isolée ne doit pas couper l'antenne.
    fn whole(&self) -> MutexGuard<'_, T>;
}

impl<T> Whole<T> for Mutex<T> {
    fn whole(&self) -> MutexGuard<'_, T> {
        self.lock().unwrap_or_else(|e| e.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn une_panique_ne_bloque_pas_le_verrou() {
        let m = std::sync::Arc::new(Mutex::new(1));
        let k = m.clone();
        let _ = std::thread::spawn(move || {
            let _g = k.lock();
            panic!("essai");
        })
        .join();
        assert!(m.is_poisoned());
        assert_eq!(*m.whole(), 1);
    }
}
