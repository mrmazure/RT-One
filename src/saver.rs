//! Écriture de la base dans une tâche à part : 0,2 s sur une grosse base, pendant lesquelles l'interface se figeait.

use crate::guard::Whole;
use crate::model::Database;
use std::sync::{Arc, Condvar, Mutex};

#[derive(Default)]
struct State {
    /// À écrire. Une demande plus récente remplace celle qui attend encore.
    next: Option<Box<Database>>,
    /// Tout écrire, même ce qui peut attendre (voir `save_parts`).
    all: bool,
    busy: bool,
    error: Option<String>,
}

#[derive(Clone)]
pub struct Saver(Arc<(Mutex<State>, Condvar)>);

impl Saver {
    pub fn new() -> Self {
        Self::with(crate::model::save_parts)
    }

    fn with(write: impl Fn(&mut Database, bool) -> Result<(), String> + Send + 'static) -> Self {
        let s = Saver(Default::default());
        let me = s.clone();
        std::thread::spawn(move || loop {
            let (lock, bell) = &*me.0;
            let (db, all) = {
                let mut g = bell.wait_while(lock.whole(), |s| s.next.is_none()).unwrap();
                g.busy = true;
                (g.next.take(), std::mem::take(&mut g.all))
            };
            let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| db.map_or(Ok(()), |mut db| write(&mut db, all))));
            let mut g = lock.whole();
            g.busy = false;
            g.error = done.unwrap_or_else(|_| Err(t!("arrêt inattendu").into())).err();
            bell.notify_all();
        });
        s
    }

    pub fn push(&self, db: &Database, all: bool) {
        let copy = Box::new(db.clone());
        let mut g = self.0 .0.whole();
        g.next = Some(copy);
        g.all |= all;
        drop(g);
        self.0 .1.notify_all();
    }

    /// Attend que tout soit écrit : avant de quitter ou d'archiver.
    pub fn wait(&self) {
        drop(self.0 .1.wait_while(self.0 .0.whole(), |s| s.busy || s.next.is_some()).unwrap());
    }

    /// Erreur de la dernière écriture, rendue une fois.
    pub fn error(&self) -> Option<String> {
        self.0 .0.whole().error.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn la_derniere_demande_est_toujours_ecrite() {
        let seen = Arc::new(Mutex::new(vec![]));
        let s2 = seen.clone();
        let s = Saver::with(move |db, _| {
            std::thread::sleep(Duration::from_millis(60));
            s2.whole().push(db.next_id);
            match db.next_id {
                7 => Err("disque plein".into()),
                8 => panic!("essai"),
                _ => Ok(()),
            }
        });
        let all: Vec<_> = (1..=7).map(|id| Database { next_id: id, ..Default::default() }).collect();
        let t = Instant::now();
        all.iter().for_each(|db| s.push(db, true));
        assert!(t.elapsed() < Duration::from_millis(50), "l'appel n'attend pas");
        s.wait();
        assert_eq!(seen.whole().last(), Some(&7));
        assert!(seen.whole().len() < 7);
        assert_eq!((s.error().as_deref(), s.error()), (Some("disque plein"), None));
        // Un plantage pendant l'écriture ne bloque ni la suite ni la fermeture.
        s.push(&Database { next_id: 8, ..Default::default() }, true);
        s.wait();
        assert!(s.error().is_some());
        s.push(&Database { next_id: 9, ..Default::default() }, true);
        s.wait();
        assert_eq!((seen.whole().last().copied(), s.error()), (Some(9), None));
    }
}
