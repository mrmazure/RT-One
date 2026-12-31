//! Réponse attendue d'un travail en arrière-plan.

use std::sync::mpsc::{Receiver, TryRecvError};

/// La réponse, si elle est arrivée. Reçue, ou perdue parce que le travail s'est arrêté en route, l'attente est levée :
/// il pourra être redemandé.
pub fn take<T>(slot: &mut Option<Receiver<T>>) -> Option<T> {
    match slot.as_ref()?.try_recv() {
        Ok(v) => {
            *slot = None;
            Some(v)
        }
        Err(TryRecvError::Empty) => None,
        Err(TryRecvError::Disconnected) => {
            *slot = None;
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn un_travail_perdu_ne_bloque_pas() {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut slot = Some(rx);
        assert_eq!(take(&mut slot), None);
        assert!(slot.is_some(), "encore en cours");
        tx.send(3).unwrap();
        assert_eq!((take(&mut slot), slot.is_none()), (Some(3), true));
        let (tx, rx) = std::sync::mpsc::channel::<u8>();
        let mut slot = Some(rx);
        drop(tx);
        assert_eq!((take(&mut slot), slot.is_none()), (None, true));
    }
}
