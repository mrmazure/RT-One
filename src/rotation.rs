//! Chansons en rouge dans les listes où l'on choisit : celles qui repasseraient trop tôt à la place visée
//! (demande de la personne). Le calcul est dans `engine.rs`, l'affichage dans `clash.rs`.

use crate::app::App;
use crate::clash::Report;
use crate::engine;
use crate::model::*;
use crate::remote::RotationAsk;
use crate::send::Send;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::rc::Rc;
use std::time::{Duration, Instant};

/// L'heure avance et les playlists changent : le calcul est refait au moins à ce rythme.
const FRESH: Duration = Duration::from_secs(10);

/// Dernier calcul, et ce qui l'a donné.
#[derive(Default)]
pub struct Rotation {
    key: u64,
    made: Option<(Instant, Rc<Report>)>,
}

impl Rotation {
    fn get(&mut self, key: u64, make: impl FnOnce() -> Report) -> Rc<Report> {
        if let Some(m) = self.made.as_ref().filter(|m| self.key == key && m.0.elapsed() < FRESH) {
            return m.1.clone();
        }
        let r = Rc::new(make());
        (self.key, self.made) = (key, Some((Instant::now(), r.clone())));
        r
    }
}

fn key(items: &[PlaylistItem], more: impl Hash) -> u64 {
    let mut h = DefaultHasher::new();
    more.hash(&mut h);
    for i in items {
        (i.uid, i.song_id, i.marks.end.to_bits()).hash(&mut h);
    }
    h.finish()
}

impl App {
    /// Première ligne de la file : heure de départ prévue.
    fn queue_start(&self) -> i64 {
        crate::ntp::now().timestamp() + self.engine.time_to_next() as i64
    }

    /// Pour la vue Chansons, à la place où un double-clic mettrait la chanson. `None` : habillage publicitaire.
    pub fn library_rotation(&mut self) -> Option<Rc<Report>> {
        if self.w.insert_ad_slot.is_some() {
            return None;
        }
        let at = (self.double_click_send() == Send::Insert).then(|| self.insert_pos());
        let replace = at.is_some() && self.w.library_replace;
        let mut cache = std::mem::take(&mut self.w.rotation);
        let r = if self.sends_to_editor() {
            let p = &self.w.ple.edit;
            let when = (p.id, p.kind as u8, p.start_minute, p.start_second, &p.start_date, &p.end_date, &p.days, p.ignore_distance);
            cache.get(key(&p.items, (true, at, replace, when)), || engine::report_list(&self.db, &self.db.playlists, p, at, replace, crate::ntp::now().timestamp()))
        } else {
            cache.get(key(&self.db.queue, (false, at, replace)), || engine::report_air(&self.db, self.queue_start(), at, replace))
        };
        self.w.rotation = cache;
        Some(r)
    }

    /// Pour l'onglet Recherche de la page à l'antenne, qui ajoute à la fin de la file.
    pub fn search_rotation(&mut self) -> Rc<Report> {
        let mut cache = std::mem::take(&mut self.w.rotation_search);
        let r = cache.get(key(&self.db.queue, ()), || engine::report_air(&self.db, self.queue_start(), None, false));
        self.w.rotation_search = cache;
        r
    }

    /// Répond à RT Link.
    pub fn rotation_asks(&mut self, asks: Vec<RotationAsk>) {
        for a in asks {
            let _ = a.done.send(a.want.report(&self.db, self.queue_start()));
        }
    }
}
